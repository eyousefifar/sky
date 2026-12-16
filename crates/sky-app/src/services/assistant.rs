//! Thin adapter between the UI and a local model backend.
//!
//! Expected sky-model integration: replace `LocalModelHttpBackend` with a
//! wrapper over `sky_model::ChatModel` / `ModelService` (or pass the port the
//! supervisor selected). The UI only depends on this trait, and offline is an
//! explicit, honest error — never a fabricated answer.

use sky_core::EpochGuard;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub trait AssistantBackend: Send + Sync {
    /// Name shown in the model chip when a backend is reachable.
    fn label(&self) -> String;
    /// True when a loopback model server is configured/reachable.
    fn is_online(&self) -> bool;
    /// Ask one text question. Must not claim success on failure.
    fn ask(&self, prompt: &str, guard: &EpochGuard) -> Result<String, String>;
}

/// Local llama.cpp OpenAI-compatible endpoint on loopback. Port comes from
/// `SKY_MODEL_PORT` (the port `sky-model` assigns to its supervised server).
/// Loopback-only; rejects non-numeric ports and non-loopback hosts.
pub struct LocalModelHttpBackend {
    port: Option<u16>,
    profile_label: String,
}

impl LocalModelHttpBackend {
    pub fn from_env(profile_label: impl Into<String>) -> Self {
        let port = std::env::var("SKY_MODEL_PORT")
            .ok()
            .and_then(|s| s.trim().parse::<u16>().ok())
            .filter(|p| *p != 0);
        Self {
            port,
            profile_label: profile_label.into(),
        }
    }

    #[allow(dead_code)]
    pub fn with_port(port: u16, profile_label: impl Into<String>) -> Self {
        Self {
            port: if port == 0 { None } else { Some(port) },
            profile_label: profile_label.into(),
        }
    }

    fn connect(&self) -> Result<TcpStream, String> {
        let port = self
            .port
            .ok_or_else(|| "Local model offline — fast commands still work".to_string())?;
        let addr = ("127.0.0.1", port)
            .to_socket_addrs()
            .map_err(|e| format!("Local model offline — {e}"))?
            .next()
            .ok_or_else(|| "Local model offline".to_string())?;
        TcpStream::connect_timeout(&addr, Duration::from_millis(400))
            .map_err(|_| "Local model offline — fast commands still work".to_string())
    }
}

impl AssistantBackend for LocalModelHttpBackend {
    fn label(&self) -> String {
        format!(
            "Local · {} (port {})",
            self.profile_label,
            self.port.unwrap_or(0)
        )
    }

    fn is_online(&self) -> bool {
        self.connect().is_ok()
    }

    fn ask(&self, prompt: &str, guard: &EpochGuard) -> Result<String, String> {
        guard.check().map_err(|e| e.to_string())?;
        let mut stream = self.connect()?;
        let _ = stream.set_read_timeout(Some(Duration::from_secs(60)));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let body = serde_json::json!({
            "model": "local",
            "messages": [{"role": "user", "content": prompt}],
            "max_tokens": 256,
            "temperature": 0.0,
            "stream": false,
        })
        .to_string();
        let req = format!(
            "POST /v1/chat/completions HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            self.port.unwrap_or(0),
            body.len(),
            body
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("Local model request failed: {e}"))?;
        let _ = stream.flush();
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            guard.check().map_err(|e| e.to_string())?;
            match stream.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => {
                    buf.extend_from_slice(&chunk[..n]);
                    if buf.len() > 4 * 1024 * 1024 {
                        return Err("Local model reply too large".into());
                    }
                }
                Err(e) => return Err(format!("Local model read failed: {e}")),
            }
        }
        guard.check().map_err(|e| e.to_string())?;
        let text = String::from_utf8_lossy(&buf);
        let (status_line, rest) = text
            .split_once("\r\n")
            .ok_or_else(|| "Local model returned no HTTP status".to_string())?;
        let (headers, body) = rest
            .split_once("\r\n\r\n")
            .ok_or_else(|| "Local model returned malformed HTTP".to_string())?;
        let status = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(0);
        if status != 200 {
            return Err(format!("Local model returned HTTP {status}"));
        }
        let is_chunked = headers.lines().any(|l| {
            l.to_ascii_lowercase().starts_with("transfer-encoding:")
                && l.to_ascii_lowercase().contains("chunked")
        });
        let decoded = if is_chunked {
            decode_chunked(body).unwrap_or_else(|| body.to_string())
        } else {
            body.to_string()
        };
        let json: serde_json::Value =
            serde_json::from_str(&decoded).map_err(|e| format!("Local model JSON error: {e}"))?;
        let content = json["choices"][0]["message"]["content"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Local model returned an empty reply".to_string())?;
        Ok(content.to_string())
    }
}

fn decode_chunked(body: &str) -> Option<String> {
    let mut out = String::new();
    let mut rest = body;
    loop {
        let (size_line, after) = rest.split_once("\r\n")?;
        let size = usize::from_str_radix(size_line.trim().split(';').next()?, 16).ok()?;
        if size == 0 {
            break;
        }
        if after.len() < size {
            return None;
        }
        out.push_str(&after[..size]);
        rest = after[size..].strip_prefix("\r\n").unwrap_or(&after[size..]);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use sky_core::Session;

    #[test]
    fn offline_backend_is_explicitly_offline() {
        // No env port in tests unless externally set; use an unused port explicitly.
        let backend = LocalModelHttpBackend::with_port(1, "linux_fast");
        let session = Session::new();
        let err = backend.ask("hello", &session.guard()).unwrap_err();
        assert!(err.contains("offline"), "{err}");
        assert!(!backend.is_online());
        let _ = backend.label();
    }

    #[test]
    fn chunked_http_body_decodes() {
        let body = "5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(decode_chunked(body).as_deref(), Some("hello world"));
    }

    #[test]
    fn cancelled_epoch_rejects_assistant_call() {
        let backend = LocalModelHttpBackend::from_env("linux_fast");
        let session = Session::new();
        let guard = session.guard();
        session.bump();
        let err = backend.ask("hello", &guard).unwrap_err();
        assert!(err.to_lowercase().contains("cancel"));
    }
}
