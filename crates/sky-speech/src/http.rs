//! Tiny loopback-only HTTP/1.1 POST client built on `std::net::TcpStream`.
//!
//! Speech engines only ever talk to local services (127.0.0.0/8 or ::1), so
//! this module deliberately rejects non-loopback hosts, HTTPS, credentials,
//! query strings and redirects.

use crate::error::SpeechError;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv6Addr, SocketAddr, TcpStream};
use std::time::{Duration, Instant};

const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoopbackEndpoint {
    pub connect_addr: SocketAddr,
    pub host_header: String,
    pub path: String,
}

impl LoopbackEndpoint {
    pub fn parse(url: &str) -> Result<Self, SpeechError> {
        let rest = url.strip_prefix("http://").ok_or_else(|| {
            SpeechError::Http(format!("only loopback http:// URLs are allowed: {url}"))
        })?;
        if url.starts_with("https://") {
            return Err(SpeechError::Http(
                "https is not allowed for loopback speech endpoints".into(),
            ));
        }
        let (authority, path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, "/"),
        };
        if authority.is_empty() {
            return Err(SpeechError::Http(format!(
                "missing host in endpoint URL: {url}"
            )));
        }
        if authority.contains('@') {
            return Err(SpeechError::Http(
                "credentials in endpoint URL are not allowed".into(),
            ));
        }
        if path.contains('?') || path.contains('#') {
            return Err(SpeechError::Http(
                "query strings/fragments are not allowed in loopback endpoints".into(),
            ));
        }
        if path.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err(SpeechError::Http(
                "invalid characters in endpoint path".into(),
            ));
        }

        if let Some(inner) = authority.strip_prefix('[') {
            let end = inner
                .find(']')
                .ok_or_else(|| SpeechError::Http("malformed IPv6 endpoint host".into()))?;
            let host = &inner[..end];
            let after = &inner[end + 1..];
            let port = if after.is_empty() {
                80
            } else if let Some(p) = after.strip_prefix(':') {
                p.parse::<u16>().map_err(|_| {
                    SpeechError::Http(format!("invalid port in endpoint URL: {url}"))
                })?
            } else {
                return Err(SpeechError::Http("malformed IPv6 endpoint host".into()));
            };
            let ip = host
                .parse::<Ipv6Addr>()
                .map_err(|_| SpeechError::Http(format!("invalid IPv6 host: {host}")))?;
            if !ip.is_loopback() {
                return Err(SpeechError::Http(format!(
                    "non-loopback host rejected: {host}"
                )));
            }
            let host_header = if port == 80 {
                format!("[{host}]")
            } else {
                format!("[{host}]:{port}")
            };
            return Ok(Self {
                connect_addr: SocketAddr::new(IpAddr::V6(ip), port),
                host_header,
                path: path.to_string(),
            });
        }

        if authority.matches(':').count() > 1 {
            return Err(SpeechError::Http("IPv6 hosts must be bracketed".into()));
        }
        let (host, port) = match authority.rsplit_once(':') {
            Some((h, p)) => {
                let port = p.parse::<u16>().map_err(|_| {
                    SpeechError::Http(format!("invalid port in endpoint URL: {url}"))
                })?;
                (h, port)
            }
            None => (authority, 80),
        };
        let host_lower = host.to_ascii_lowercase();
        let ip: IpAddr = if host_lower == "localhost" {
            IpAddr::from([127, 0, 0, 1])
        } else {
            host_lower.parse::<IpAddr>().map_err(|_| {
                SpeechError::Http(format!(
                    "endpoint host must be a loopback IP or localhost: {host}"
                ))
            })?
        };
        if !ip.is_loopback() {
            return Err(SpeechError::Http(format!(
                "non-loopback host rejected: {host}"
            )));
        }
        let host_header = if port == 80 {
            host_lower
        } else {
            format!("{host_lower}:{port}")
        };
        Ok(Self {
            connect_addr: SocketAddr::new(ip, port),
            host_header,
            path: path.to_string(),
        })
    }
}

struct ResponseHead {
    status: u16,
    headers: Vec<(String, String)>,
    header_end: usize,
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_head(buf: &[u8]) -> Result<Option<ResponseHead>, SpeechError> {
    let Some(end) = find_subslice(buf, b"\r\n\r\n") else {
        return Ok(None);
    };
    let text = std::str::from_utf8(&buf[..end])
        .map_err(|_| SpeechError::Http("response headers are not UTF-8".into()))?;
    let mut lines = text.split("\r\n");
    let status_line = lines.next().unwrap_or("");
    let mut parts = status_line.split_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(SpeechError::Http(format!(
            "malformed status line: {status_line:?}"
        )));
    }
    let status = parts
        .next()
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| SpeechError::Http(format!("malformed status line: {status_line:?}")))?;
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(SpeechError::Http(format!(
                "malformed header line: {line:?}"
            )));
        };
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    Ok(Some(ResponseHead {
        status,
        headers,
        header_end: end + 4,
    }))
}

fn header_value<'a>(head: &'a ResponseHead, name: &str) -> Option<&'a str> {
    head.headers
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
}

fn decode_chunked(data: &[u8]) -> Result<Option<Vec<u8>>, SpeechError> {
    let mut rest = data;
    let mut out = Vec::new();
    loop {
        let Some(pos) = find_subslice(rest, b"\r\n") else {
            return Ok(None);
        };
        let line = std::str::from_utf8(&rest[..pos])
            .map_err(|_| SpeechError::Http("invalid chunk header".into()))?;
        let size_part = line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_part, 16)
            .map_err(|_| SpeechError::Http(format!("invalid chunk size: {size_part:?}")))?;
        rest = &rest[pos + 2..];
        if size == 0 {
            // Final chunk; accept either the trailing CRLF or EOF.
            return Ok(Some(out));
        }
        if rest.len() < size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&rest[..size]);
        if &rest[size..size + 2] != b"\r\n" {
            return Err(SpeechError::Http("malformed chunk terminator".into()));
        }
        rest = &rest[size + 2..];
    }
}

fn finish_body(head: &ResponseHead, all: &[u8], eof: bool) -> Result<Option<Vec<u8>>, SpeechError> {
    if (300..400).contains(&head.status) {
        return Err(SpeechError::Http(format!(
            "redirects are not allowed (status {})",
            head.status
        )));
    }
    let body = &all[head.header_end..];
    if !(200..300).contains(&head.status) {
        let snippet = String::from_utf8_lossy(&body[..body.len().min(200)]).to_string();
        return Err(SpeechError::Http(format!(
            "endpoint returned status {}: {}",
            head.status,
            snippet.trim()
        )));
    }
    let chunked = header_value(head, "transfer-encoding")
        .map(|v| v.to_ascii_lowercase().contains("chunked"))
        .unwrap_or(false);
    if chunked {
        match decode_chunked(body)? {
            Some(decoded) => Ok(Some(decoded)),
            None if eof => Err(SpeechError::Http("incomplete chunked response".into())),
            None => Ok(None),
        }
    } else if let Some(cl) = header_value(head, "content-length") {
        let len = cl
            .parse::<usize>()
            .map_err(|_| SpeechError::Http(format!("invalid Content-Length: {cl}")))?;
        if body.len() >= len {
            Ok(Some(body[..len].to_vec()))
        } else if eof {
            Err(SpeechError::Http("incomplete response body".into()))
        } else {
            Ok(None)
        }
    } else if eof {
        Ok(Some(body.to_vec()))
    } else {
        Ok(None)
    }
}

/// POST a body to a validated loopback endpoint and return the response body.
pub fn post_loopback(
    endpoint: &LoopbackEndpoint,
    content_type: &str,
    body: &[u8],
    timeout: Duration,
) -> Result<Vec<u8>, SpeechError> {
    let mut stream = TcpStream::connect_timeout(&endpoint.connect_addr, timeout)
        .map_err(|e| SpeechError::Http(format!("connect {}: {e}", endpoint.connect_addr)))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(SpeechError::Io)?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(SpeechError::Io)?;

    let head = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nAccept: */*\r\nConnection: close\r\n\r\n",
        endpoint.path,
        endpoint.host_header,
        content_type,
        body.len()
    );
    stream.write_all(head.as_bytes()).map_err(SpeechError::Io)?;
    stream.write_all(body).map_err(SpeechError::Io)?;
    stream.flush().map_err(SpeechError::Io)?;

    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut parsed: Option<ResponseHead> = None;
    loop {
        if Instant::now() >= deadline {
            return Err(SpeechError::Timeout("http response timed out".into()));
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                let Some(head) = parsed else {
                    return Err(SpeechError::Http(
                        "connection closed before response headers".into(),
                    ));
                };
                return finish_body(&head, &buf, true)?
                    .ok_or_else(|| SpeechError::Http("empty response body".into()));
            }
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if buf.len() > MAX_RESPONSE_BYTES {
                    return Err(SpeechError::Http("response exceeds size limit".into()));
                }
                if parsed.is_none() {
                    parsed = parse_head(&buf)?;
                }
                if let Some(ref head) = parsed {
                    if let Some(done) = finish_body(head, &buf, false)? {
                        return Ok(done);
                    }
                }
            }
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Err(SpeechError::Timeout("http response timed out".into()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(SpeechError::Io(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_loopback_endpoints() {
        let e = LoopbackEndpoint::parse("http://127.0.0.1:8080/v1/audio/transcriptions").unwrap();
        assert_eq!(e.connect_addr.port(), 8080);
        assert_eq!(e.host_header, "127.0.0.1:8080");
        assert_eq!(e.path, "/v1/audio/transcriptions");

        let e = LoopbackEndpoint::parse("http://localhost/inference").unwrap();
        assert_eq!(e.connect_addr, SocketAddr::from(([127, 0, 0, 1], 80)));
        assert_eq!(e.host_header, "localhost");

        let e = LoopbackEndpoint::parse("http://127.0.0.5:9000/x").unwrap();
        assert!(e.connect_addr.ip().is_loopback());

        let e = LoopbackEndpoint::parse("http://[::1]:1234/inference").unwrap();
        assert!(e.connect_addr.ip().is_loopback());
        assert_eq!(e.host_header, "[::1]:1234");
    }

    #[test]
    fn rejects_non_loopback_and_unsafe_urls() {
        for url in [
            "http://example.com/v1",
            "http://192.168.1.10:8080/v1",
            "http://10.0.0.1/v1",
            "http://localhost.evil.com/v1",
            "http://127.0.0.1.evil.com/v1",
            "https://127.0.0.1/v1",
            "http://user:pass@127.0.0.1/v1",
            "http://127.0.0.1:8080/v1?x=1",
            "http://127.0.0.1:8080/v1#frag",
            "ftp://127.0.0.1/v1",
            "http://[::2]:8080/v1",
            "http://127.0.0.1:notaport/v1",
            "",
        ] {
            assert!(LoopbackEndpoint::parse(url).is_err(), "should reject {url}");
        }
    }

    #[test]
    fn decode_chunked_handles_single_and_incomplete() {
        let full = b"5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(full).unwrap().unwrap(), b"hello world");
        assert_eq!(decode_chunked(b"5\r\nhel").unwrap(), None);
        assert!(decode_chunked(b"zz\r\n").is_err());
    }

    #[test]
    fn post_round_trip_with_test_server() {
        use crate::test_support::{ResponseSpec, TestServer};
        let server = TestServer::start(vec![ResponseSpec::ok_bytes(
            "application/json",
            b"{\"ok\":true}",
        )]);
        let endpoint = LoopbackEndpoint::parse(&server.url("/echo")).unwrap();
        let body = post_loopback(
            &endpoint,
            "application/json",
            b"{\"a\":1}",
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(body, b"{\"ok\":true}");
        let reqs = server.finish();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].method, "POST");
        assert_eq!(reqs[0].path, "/echo");
        assert_eq!(reqs[0].header("content-type"), Some("application/json"));
        assert_eq!(reqs[0].body, b"{\"a\":1}");
    }

    #[test]
    fn post_handles_chunked_and_errors() {
        use crate::test_support::{ResponseSpec, TestServer};
        let mut spec = ResponseSpec::ok_bytes("application/json", b"{\"a\":1}");
        spec.chunked = true;
        let server = TestServer::start(vec![spec]);
        let endpoint = LoopbackEndpoint::parse(&server.url("/chunk")).unwrap();
        let body =
            post_loopback(&endpoint, "application/json", b"{}", Duration::from_secs(2)).unwrap();
        assert_eq!(body, b"{\"a\":1}");
        server.finish();

        let server = TestServer::start(vec![ResponseSpec::status(500, "text/plain", b"boom")]);
        let endpoint = LoopbackEndpoint::parse(&server.url("/err")).unwrap();
        let err = post_loopback(&endpoint, "application/json", b"{}", Duration::from_secs(2))
            .unwrap_err();
        assert!(matches!(err, SpeechError::Http(_)));
        server.finish();

        let server = TestServer::start(vec![ResponseSpec::status(302, "text/plain", b"")]);
        let endpoint = LoopbackEndpoint::parse(&server.url("/redir")).unwrap();
        let err = post_loopback(&endpoint, "application/json", b"{}", Duration::from_secs(2))
            .unwrap_err();
        assert!(err.to_string().contains("redirect"));
        server.finish();
    }
}
