//! Minimal loopback HTTP helpers. No redirects, no TLS, loopback only.

use sky_core::SkyError;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::time::Duration;

pub fn validate_loopback_url(url: &str) -> Result<(String, u16), SkyError> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| SkyError::Backend("only http:// loopback URLs are allowed".into()))?;
    let (authority, _path) = rest.split_once('/').unwrap_or((rest, ""));
    if rest.contains('?') || rest.contains('#') {
        return Err(SkyError::Backend(
            "URL query/fragment is not allowed".into(),
        ));
    }
    if authority.contains('@') {
        return Err(SkyError::Backend("URL credentials are not allowed".into()));
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (
            h,
            p.parse::<u16>()
                .map_err(|_| SkyError::Backend("invalid port".into()))?,
        ),
        None => (authority, 80),
    };
    if host != "127.0.0.1" && host != "localhost" && host != "[::1]" && host != "::1" {
        return Err(SkyError::Backend(format!(
            "non-loopback host rejected: {host}"
        )));
    }
    Ok((host.trim_matches(['[', ']']).to_string(), port))
}

/// Pick a free loopback port (bind and release).
pub fn free_loopback_port() -> Result<u16, SkyError> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .map_err(|e| SkyError::Backend(format!("bind loopback: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| SkyError::Backend(e.to_string()))?
        .port();
    Ok(port)
}

pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

/// Blocking GET against loopback with a total timeout.
pub fn http_get(
    host: &str,
    port: u16,
    path: &str,
    timeout: Duration,
) -> Result<HttpResponse, SkyError> {
    let ip: IpAddr = host
        .parse()
        .unwrap_or(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST));
    if !ip.is_loopback() {
        return Err(SkyError::Backend("non-loopback request rejected".into()));
    }
    let addr = SocketAddr::new(ip, port);
    let mut stream =
        TcpStream::connect_timeout(&addr, timeout).map_err(|e| SkyError::Backend(e.to_string()))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| SkyError::Backend(e.to_string()))?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|e| SkyError::Backend(e.to_string()))?;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| SkyError::Backend(e.to_string()))?;
    stream
        .flush()
        .map_err(|e| SkyError::Backend(e.to_string()))?;
    let mut buf = Vec::new();
    stream
        .read_to_end(&mut buf)
        .map_err(|e| SkyError::Backend(e.to_string()))?;
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| SkyError::Backend("malformed HTTP response".into()))?;
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| SkyError::Backend("missing HTTP status".into()))?;
    Ok(HttpResponse {
        status,
        body: body.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_validation_rejects_remote_and_credentials() {
        assert_eq!(
            validate_loopback_url("http://127.0.0.1:8080/v1/chat").unwrap(),
            ("127.0.0.1".into(), 8080)
        );
        assert_eq!(
            validate_loopback_url("http://localhost:9/").unwrap(),
            ("localhost".into(), 9)
        );
        for bad in [
            "https://127.0.0.1:8080/",
            "http://example.com/",
            "http://user:pass@127.0.0.1:1/",
            "http://127.0.0.1:1/?x=1",
            "http://127.0.0.1:1/#frag",
            "http://127.0.0.1:1@evil.com/",
        ] {
            assert!(validate_loopback_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn free_port_and_get() {
        let port = free_loopback_port().unwrap();
        assert!(port > 0);
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let handle = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf);
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
        });
        let r = http_get("127.0.0.1", port, "/health", Duration::from_secs(2)).unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.body, "ok");
        handle.join().unwrap();
        assert!(http_get("127.0.0.1", port, "/health", Duration::from_millis(100)).is_err());
    }
}
