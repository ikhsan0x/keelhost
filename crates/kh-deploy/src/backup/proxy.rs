//! A loopback HTTP `CONNECT` proxy that lets restic reach exactly one
//! endpoint, at an address the panel checked.
//!
//! restic resolves names itself and has no option to pin an address, so
//! for each run the panel resolves the endpoint, checks that every answer
//! is public, and starts this proxy with `HTTPS_PROXY` pointing at it.
//! The proxy accepts only `CONNECT <endpoint host>:<port>` and always
//! connects to the checked address, so a second DNS answer cannot send
//! restic (and the access keys it carries) anywhere else. TLS still runs
//! end to end between restic and the endpoint.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::task::JoinHandle;

const MAX_HEAD: usize = 4096;
const MAX_TUNNELS: usize = 32;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const HEAD_TIMEOUT: Duration = Duration::from_secs(10);

/// A running proxy. Dropping it stops accepting and closes every tunnel.
#[derive(Debug)]
pub struct PinnedProxy {
    addr: SocketAddr,
    task: JoinHandle<()>,
}

impl Drop for PinnedProxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl PinnedProxy {
    /// Listens on `127.0.0.1:<random port>` and tunnels `host:port` to
    /// `ip:port`.
    pub async fn start(host: &str, port: u16, ip: IpAddr) -> std::io::Result<Self> {
        let listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).await?;
        let addr = listener.local_addr()?;
        let allowed = Arc::new(format!("{}:{port}", host.to_ascii_lowercase()));
        let upstream = SocketAddr::new(ip, port);
        let slots = Arc::new(Semaphore::new(MAX_TUNNELS));
        let task = tokio::spawn(async move {
            let mut tunnels = tokio::task::JoinSet::new();
            loop {
                let Ok((conn, _)) = listener.accept().await else {
                    // Out of descriptors or similar: back off, do not spin.
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                };
                let Ok(permit) = slots.clone().try_acquire_owned() else {
                    drop(conn);
                    continue;
                };
                let allowed = allowed.clone();
                tunnels.spawn(async move {
                    let _permit = permit;
                    let _ = tunnel(conn, &allowed, upstream).await;
                });
                // Reap finished tunnels so the set does not grow.
                while tunnels.try_join_next().is_some() {}
            }
        });
        Ok(Self { addr, task })
    }

    /// The value for `HTTPS_PROXY`.
    pub fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

/// Reads the request head; returns it and any bytes that came after it.
async fn read_head(conn: &mut TcpStream) -> Option<(String, Vec<u8>)> {
    let mut buf = Vec::with_capacity(512);
    let mut chunk = [0u8; 512];
    loop {
        if let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let rest = buf.split_off(end + 4);
            let head = String::from_utf8(buf).ok()?;
            return Some((head, rest));
        }
        if buf.len() >= MAX_HEAD {
            return None;
        }
        let n = conn.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
}

/// The authority of a `CONNECT` request line, if that is what it is.
pub(crate) fn connect_target(head: &str) -> Option<&str> {
    let line = head.lines().next()?;
    let mut parts = line.split(' ');
    let (method, target, version) = (parts.next()?, parts.next()?, parts.next()?);
    let ok = method == "CONNECT"
        && parts.next().is_none()
        && (version == "HTTP/1.1" || version == "HTTP/1.0");
    ok.then_some(target)
}

async fn tunnel(mut conn: TcpStream, allowed: &str, upstream: SocketAddr) -> std::io::Result<()> {
    let Ok(Some((head, early))) = tokio::time::timeout(HEAD_TIMEOUT, read_head(&mut conn)).await
    else {
        return Ok(());
    };
    let permitted = connect_target(&head).is_some_and(|t| t.eq_ignore_ascii_case(allowed));
    if !permitted {
        conn.write_all(b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await?;
        return Ok(());
    }
    let mut up = match tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(upstream)).await {
        Ok(Ok(s)) => s,
        _ => {
            conn.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
            .await?;
            return Ok(());
        }
    };
    conn.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
        .await?;
    if !early.is_empty() {
        up.write_all(&early).await?;
    }
    tokio::io::copy_bidirectional(&mut conn, &mut up).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_connect_lines_are_read_as_targets() {
        assert_eq!(
            connect_target("CONNECT s3.example.com:443 HTTP/1.1\r\nHost: x\r\n\r\n"),
            Some("s3.example.com:443")
        );
        assert_eq!(connect_target("GET http://a/ HTTP/1.1\r\n\r\n"), None);
        assert_eq!(connect_target("CONNECT a:1 HTTP/1.1 extra\r\n\r\n"), None);
        assert_eq!(connect_target("CONNECT a:1 HTTP/2\r\n\r\n"), None);
    }

    async fn ask(proxy: &PinnedProxy, line: &str) -> (String, TcpStream) {
        let mut s = TcpStream::connect(proxy.addr).await.unwrap();
        s.write_all(format!("{line}\r\nHost: x\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut buf = vec![0u8; 256];
        let n = s.read(&mut buf).await.unwrap();
        (String::from_utf8_lossy(&buf[..n]).into_owned(), s)
    }

    #[tokio::test]
    async fn tunnels_only_the_allowed_endpoint_to_the_pinned_address() {
        // An "upstream" that echoes, standing in for the S3 endpoint.
        let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = echo.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = echo.accept().await {
                tokio::spawn(async move {
                    let (mut r, mut w) = c.split();
                    let _ = tokio::io::copy(&mut r, &mut w).await;
                });
            }
        });
        let proxy = PinnedProxy::start("S3.Example.com", port, "127.0.0.1".parse().unwrap())
            .await
            .unwrap();

        // Another host, another port, or a plain request: refused.
        for line in [
            format!("CONNECT evil.example.net:{port} HTTP/1.1"),
            "CONNECT s3.example.com:1 HTTP/1.1".to_owned(),
            format!("CONNECT 127.0.0.1:{port} HTTP/1.1"),
            "GET http://169.254.169.254/ HTTP/1.1".to_owned(),
        ] {
            let (answer, _) = ask(&proxy, &line).await;
            assert!(answer.starts_with("HTTP/1.1 403"), "{line}: {answer}");
        }

        // The endpoint itself: tunnelled to the pinned address, whatever
        // the name would resolve to now.
        let (answer, mut s) = ask(&proxy, &format!("CONNECT s3.example.com:{port} HTTP/1.1")).await;
        assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
        s.write_all(b"ping").await.unwrap();
        let mut buf = [0u8; 4];
        s.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"ping");

        // Dropping the proxy stops it.
        let addr = proxy.addr;
        drop(proxy);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(TcpStream::connect(addr).await.is_err());
    }
}
