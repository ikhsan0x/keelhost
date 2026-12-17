//! Health probe for a freshly started container, over its loopback port.

use std::future::Future;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

pub trait Probe: Send + Sync + 'static {
    /// Resolves to `Ok(())` once the app answers on `port`, or to the last
    /// problem seen once `deadline` has passed.
    fn wait_healthy(
        &self,
        port: u16,
        deadline: Duration,
    ) -> impl Future<Output = Result<(), String>> + Send;
}

/// Sends `GET /` over HTTP/1.0 to 127.0.0.1 and accepts any status below
/// 500: a 404 or a redirect still proves the app is up.
#[derive(Debug, Clone)]
pub struct HttpProbe {
    pub interval: Duration,
}

impl Default for HttpProbe {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(1),
        }
    }
}

/// Reads the status code from the first line of an HTTP response.
pub(crate) fn status_code(head: &[u8]) -> Option<u16> {
    let line = head.split(|b| *b == b'\n').next()?;
    let text = std::str::from_utf8(line).ok()?;
    let mut parts = text.split_whitespace();
    if !parts.next()?.starts_with("HTTP/") {
        return None;
    }
    parts.next()?.parse().ok()
}

/// One uptime check: the status code if the app answered, and whether it
/// counts as up. Gives up after 5 seconds.
pub async fn check_once(port: u16) -> (Option<u16>, Result<(), String>) {
    let attempt = async {
        let mut stream = TcpStream::connect(("127.0.0.1", port))
            .await
            .map_err(|e| format!("connect: {}", e.kind()))?;
        stream
            .write_all(b"GET / HTTP/1.0\r\nHost: localhost\r\nUser-Agent: keelhost-probe\r\n\r\n")
            .await
            .map_err(|e| format!("write: {}", e.kind()))?;
        let mut head = [0u8; 64];
        let n = stream
            .read(&mut head)
            .await
            .map_err(|e| format!("read: {}", e.kind()))?;
        Ok::<_, String>(status_code(&head[..n]))
    };
    match tokio::time::timeout(Duration::from_secs(5), attempt).await {
        Err(_) => (None, Err("timed out".into())),
        Ok(Err(e)) => (None, Err(e)),
        Ok(Ok(None)) => (None, Err("not an HTTP response".into())),
        Ok(Ok(Some(code))) if code < 500 => (Some(code), Ok(())),
        Ok(Ok(Some(code))) => (Some(code), Err(format!("HTTP {code}"))),
    }
}

async fn probe_once(port: u16) -> Result<(), String> {
    check_once(port).await.1
}

impl Probe for HttpProbe {
    async fn wait_healthy(&self, port: u16, deadline: Duration) -> Result<(), String> {
        let until = tokio::time::Instant::now() + deadline;
        loop {
            let attempt = tokio::time::timeout(Duration::from_secs(5), probe_once(port))
                .await
                .unwrap_or_else(|_| Err("timed out".into()));
            match attempt {
                Ok(()) => return Ok(()),
                Err(e) if tokio::time::Instant::now() + self.interval >= until => {
                    return Err(e);
                }
                Err(_) => tokio::time::sleep(self.interval).await,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn parses_status_lines() {
        assert_eq!(status_code(b"HTTP/1.1 200 OK\r\n"), Some(200));
        assert_eq!(status_code(b"HTTP/1.0 503 Busy"), Some(503));
        assert_eq!(status_code(b"SSH-2.0-OpenSSH"), None);
        assert_eq!(status_code(b""), None);
    }

    async fn serve(answer: &'static [u8]) -> u16 {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                let mut buf = [0u8; 256];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(answer).await;
            }
        });
        port
    }

    #[tokio::test]
    async fn accepts_4xx_rejects_5xx_and_silence() {
        let probe = HttpProbe {
            interval: Duration::from_millis(50),
        };
        let ok = serve(b"HTTP/1.1 404 Not Found\r\n\r\n").await;
        probe
            .wait_healthy(ok, Duration::from_secs(1))
            .await
            .unwrap();
        let bad = serve(b"HTTP/1.1 502 Bad Gateway\r\n\r\n").await;
        let err = probe.wait_healthy(bad, Duration::from_millis(200)).await;
        assert_eq!(err, Err("HTTP 502".into()));
        let closed = TcpListener::bind("127.0.0.1:0")
            .await
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert!(
            probe
                .wait_healthy(closed, Duration::from_millis(200))
                .await
                .is_err()
        );
    }
}
