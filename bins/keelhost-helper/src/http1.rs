//! A deliberately tiny HTTP/1.1 client for the Caddy admin API and the
//! Docker Engine API, both over Unix sockets. The helper may not depend on
//! HTTP crates (lint-arch), and both APIs need only one request per
//! connection with `Connection: close`.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

/// Default cap on a buffered response.
pub const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;

#[derive(Debug)]
pub enum HttpError {
    Io(std::io::Error),
    InvalidRequest(&'static str),
    InvalidResponse(&'static str),
    TooLarge(u64),
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Io(e) => write!(f, "I/O error on the API socket: {e}"),
            HttpError::InvalidRequest(m) => write!(f, "invalid request: {m}"),
            HttpError::InvalidResponse(m) => write!(f, "invalid HTTP response: {m}"),
            HttpError::TooLarge(max) => write!(f, "response exceeds {max} bytes"),
        }
    }
}

impl std::error::Error for HttpError {}

impl From<std::io::Error> for HttpError {
    fn from(e: std::io::Error) -> Self {
        HttpError::Io(e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub body: Vec<u8>,
}

impl HttpResponse {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Sends one request and reads the whole response (at most
/// [`MAX_RESPONSE_BYTES`]).
pub fn request(
    socket: &Path,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    timeout: Duration,
) -> Result<HttpResponse, HttpError> {
    request_limited(socket, method, path, body, timeout, MAX_RESPONSE_BYTES)
}

/// Like [`request`], with a caller-chosen response cap. `timeout` applies
/// to each read and write, not to the whole exchange.
pub fn request_limited(
    socket: &Path,
    method: &str,
    path: &str,
    body: Option<&[u8]>,
    timeout: Duration,
    max_bytes: u64,
) -> Result<HttpResponse, HttpError> {
    let body = body.unwrap_or_default();
    let len = body.len() as u64;
    exchange(
        socket,
        method,
        path,
        "application/json",
        &mut &body[..],
        len,
        timeout,
        max_bytes,
    )
}

/// Sends exactly `len` bytes read from `body` as the request body (an
/// image build context), then reads the response like [`request_limited`].
#[allow(clippy::too_many_arguments)]
pub fn request_stream(
    socket: &Path,
    method: &str,
    path: &str,
    content_type: &str,
    body: &mut dyn Read,
    len: u64,
    timeout: Duration,
    max_bytes: u64,
) -> Result<HttpResponse, HttpError> {
    exchange(
        socket,
        method,
        path,
        content_type,
        body,
        len,
        timeout,
        max_bytes,
    )
}

/// Sends a JSON `POST` and returns the status with the rest of the answer
/// unread, for output that is too long to keep. The answer must end when
/// the connection does, as Docker's raw streams do. `silence` is the
/// longest wait for the next byte.
pub fn open_stream(
    socket: &Path,
    path: &str,
    body: &[u8],
    silence: Duration,
) -> Result<(u16, impl Read + use<>), HttpError> {
    let mut stream = send(
        socket,
        "POST",
        path,
        "application/json",
        &mut &body[..],
        body.len() as u64,
        silence,
    )?;
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        let mut byte = [0u8];
        if head.len() >= MAX_HEAD_BYTES || stream.read(&mut byte)? == 0 {
            return Err(HttpError::InvalidResponse("no header terminator"));
        }
        head.push(byte[0]);
    }
    let (_, _, status) = parse_head(&head)?;
    if (200..300).contains(&status) && self_delimiting(&head) {
        return Err(HttpError::InvalidResponse("expected a raw stream"));
    }
    Ok((status, std::io::BufReader::with_capacity(64 * 1024, stream)))
}

/// Most bytes a streamed answer's headers may take.
const MAX_HEAD_BYTES: usize = 16 * 1024;

#[allow(clippy::too_many_arguments)]
fn exchange(
    socket: &Path,
    method: &str,
    path: &str,
    content_type: &str,
    body: &mut dyn Read,
    len: u64,
    timeout: Duration,
    max_bytes: u64,
) -> Result<HttpResponse, HttpError> {
    let stream = send(socket, method, path, content_type, body, len, timeout)?;
    let mut raw = Vec::new();
    match (&stream).take(max_bytes + 1).read_to_end(&mut raw) {
        Ok(_) => {}
        // Docker's builder stops reading a build context at the tar's
        // end-of-archive marker, so record padding after it stays unread
        // and closing the socket resets ours. Whatever arrived before the
        // reset is kept, and it only counts if it is a complete response:
        // a cut-off chunked body fails to parse below.
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionReset && self_delimiting(&raw) => {}
        Err(e) => return Err(e.into()),
    }
    if raw.len() as u64 > max_bytes {
        return Err(HttpError::TooLarge(max_bytes));
    }
    parse_response(&raw)
}

/// Checks and sends a request. `timeout` applies to each read and write.
fn send(
    socket: &Path,
    method: &str,
    path: &str,
    content_type: &str,
    body: &mut dyn Read,
    len: u64,
    timeout: Duration,
) -> Result<UnixStream, HttpError> {
    if !matches!(method, "GET" | "POST" | "PATCH" | "PUT" | "DELETE") {
        return Err(HttpError::InvalidRequest("unsupported method"));
    }
    if !path.starts_with('/') || path.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return Err(HttpError::InvalidRequest(
            "path must be absolute and printable",
        ));
    }
    if !matches!(content_type, "application/json" | "application/x-tar") {
        return Err(HttpError::InvalidRequest("unsupported content type"));
    }
    let mut stream = UnixStream::connect(socket)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    // Caddy checks Host against its allowed origins; for a Unix socket the
    // defaults include "localhost". Docker ignores it.
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nAccept: application/json\r\n\
         Content-Type: {content_type}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes())?;
    let sent = std::io::copy(&mut body.take(len), &mut stream)?;
    if sent != len {
        return Err(HttpError::InvalidRequest("body is shorter than its length"));
    }
    stream.flush()?;
    Ok(stream)
}

/// True when the response head says where its body ends (a length or
/// chunked encoding), so a truncated body is detected by the parser. A body
/// that ends at connection close cannot be told apart from a cut-off one.
fn self_delimiting(raw: &[u8]) -> bool {
    let Some(split) = find(raw, b"\r\n\r\n") else {
        return false;
    };
    String::from_utf8_lossy(&raw[..split])
        .split("\r\n")
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .any(|(name, value)| {
            name.eq_ignore_ascii_case("content-length")
                || (name.eq_ignore_ascii_case("transfer-encoding")
                    && value.trim().eq_ignore_ascii_case("chunked"))
        })
}

/// Splits a response into its headers and the rest, and reads the status.
fn parse_head(raw: &[u8]) -> Result<(&str, &[u8], u16), HttpError> {
    let split = find(raw, b"\r\n\r\n").ok_or(HttpError::InvalidResponse("no header terminator"))?;
    let head = std::str::from_utf8(&raw[..split])
        .map_err(|_| HttpError::InvalidResponse("headers are not UTF-8"))?;
    let rest = &raw[split + 4..];

    let mut lines = head.split("\r\n");
    let status_line = lines
        .next()
        .ok_or(HttpError::InvalidResponse("empty response"))?;
    let mut parts = status_line.splitn(3, ' ');
    let version = parts.next().unwrap_or_default();
    if !version.starts_with("HTTP/1.") {
        return Err(HttpError::InvalidResponse("not HTTP/1.x"));
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or(HttpError::InvalidResponse("bad status code"))?;
    Ok((head, rest, status))
}

/// Parses a complete HTTP/1.1 response (identity or chunked body).
pub fn parse_response(raw: &[u8]) -> Result<HttpResponse, HttpError> {
    let (head, rest, status) = parse_head(raw)?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in head.split("\r\n").skip(1) {
        let Some((name, value)) = line.split_once(':') else {
            return Err(HttpError::InvalidResponse("malformed header"));
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(
                value
                    .parse()
                    .map_err(|_| HttpError::InvalidResponse("bad content-length"))?,
            );
        } else if name.eq_ignore_ascii_case("transfer-encoding") {
            chunked = value.eq_ignore_ascii_case("chunked");
        }
    }

    let body = if chunked {
        decode_chunked(rest)?
    } else if let Some(len) = content_length {
        rest.get(..len)
            .ok_or(HttpError::InvalidResponse(
                "body shorter than content-length",
            ))?
            .to_vec()
    } else {
        rest.to_vec()
    };
    Ok(HttpResponse { status, body })
}

fn decode_chunked(mut data: &[u8]) -> Result<Vec<u8>, HttpError> {
    let mut out = Vec::new();
    loop {
        let line_end = find(data, b"\r\n").ok_or(HttpError::InvalidResponse("truncated chunk"))?;
        let size_line = std::str::from_utf8(&data[..line_end])
            .map_err(|_| HttpError::InvalidResponse("bad chunk size"))?;
        let size_hex = size_line.split(';').next().unwrap_or_default().trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| HttpError::InvalidResponse("bad chunk size"))?;
        data = &data[line_end + 2..];
        if size == 0 {
            return Ok(out);
        }
        let end = size
            .checked_add(2)
            .ok_or(HttpError::InvalidResponse("chunk too large"))?;
        let chunk = data
            .get(..size)
            .ok_or(HttpError::InvalidResponse("truncated chunk"))?;
        if data.get(size..end) != Some(b"\r\n".as_slice()) {
            return Err(HttpError::InvalidResponse("missing chunk terminator"));
        }
        out.extend_from_slice(chunk);
        data = &data[end..];
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_content_length_response() {
        let r = parse_response(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]extra").unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, b"[]");
    }

    #[test]
    fn parses_chunked_response() {
        let raw = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\n[1,\r\n2\r\n2]\r\n0\r\n\r\n";
        let r = parse_response(raw).unwrap();
        assert_eq!(r.body, b"[1,2]");
    }

    #[test]
    fn rejects_garbage() {
        for raw in [
            &b""[..],
            b"HTTP/1.1 200 OK\r\n",
            b"SMTP 200 OK\r\n\r\n",
            b"HTTP/1.1 abc OK\r\n\r\n",
            b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nshort",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nffffffffffffffff\r\n",
        ] {
            assert!(parse_response(raw).is_err());
        }
    }

    #[test]
    fn refuses_header_injection_in_path() {
        let err = request(
            Path::new("/nonexistent"),
            "GET",
            "/config\r\nX-Evil: 1",
            None,
            Duration::from_secs(1),
        )
        .unwrap_err();
        assert!(matches!(err, HttpError::InvalidRequest(_)));
    }

    #[test]
    fn only_self_delimiting_responses_survive_a_reset() {
        assert!(self_delimiting(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n0\r\n\r\n"
        ));
        assert!(self_delimiting(
            b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n"
        ));
        assert!(!self_delimiting(
            b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\npartial"
        ));
        assert!(!self_delimiting(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked"
        ));
        assert!(!self_delimiting(b""));
        // A cut-off chunked body is still refused by the parser.
        assert!(
            parse_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\nabc")
                .is_err()
        );
    }
}
