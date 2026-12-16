//! Model download manifest + checksum-verified streaming downloads into
//! `~/.cache/sky/models/` (never into git). Downloads only on explicit action.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sky_core::{ModelsConfig, SkyError};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestFile {
    pub name: String,
    pub role: String,
    pub repo: String,
    pub url: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DownloadManifest {
    pub model_id: String,
    pub files: Vec<ManifestFile>,
}

pub fn cache_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("SKY_MODEL_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(dir) = std::env::var("XDG_CACHE_HOME") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("sky").join("models");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
    PathBuf::from(home)
        .join(".cache")
        .join("sky")
        .join("models")
}

pub fn model_path_in(root: &Path, model_id: &str, file_name: &str) -> PathBuf {
    root.join(model_id).join(file_name)
}

pub fn model_path(model_id: &str, file_name: &str) -> PathBuf {
    model_path_in(&cache_dir(), model_id, file_name)
}

pub fn manifest_for(cfg: &ModelsConfig, model_id: &str) -> Result<DownloadManifest, SkyError> {
    let spec = cfg
        .models
        .get(model_id)
        .ok_or_else(|| SkyError::Config(format!("unknown model '{model_id}'")))?;
    if spec.files.is_empty() {
        return Err(SkyError::Config(format!(
            "model '{model_id}' has no downloadable files"
        )));
    }
    let files = spec
        .files
        .iter()
        .map(|f| {
            let repo = f
                .repo
                .clone()
                .filter(|r| !r.trim().is_empty())
                .unwrap_or_else(|| spec.hf_repo.clone());
            if repo.trim().is_empty() {
                return Err(SkyError::Config(format!(
                    "model '{model_id}' file '{}' has no repository",
                    f.name
                )));
            }
            if !f.size_mib.is_finite() || f.size_mib <= 0.0 || f.size_bytes == 0 {
                return Err(SkyError::Config(format!(
                    "model '{model_id}' file '{}' has invalid size",
                    f.name
                )));
            }
            let size_bytes = f.size_bytes;
            let sha256 = f
                .sha256
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    SkyError::Config(format!(
                        "model '{model_id}' file '{}' is missing required sha256",
                        f.name
                    ))
                })?;
            if sha256.len() != 64 || !sha256.chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(SkyError::Config(format!(
                    "model '{model_id}' file '{}' has invalid sha256",
                    f.name
                )));
            }
            let sha256 = sha256.to_ascii_lowercase();
            let role = match f.role {
                sky_core::config::FileRole::Model => "model",
                sky_core::config::FileRole::Mmproj => "mmproj",
                sky_core::config::FileRole::Draft => "draft",
                sky_core::config::FileRole::Mtp => "mtp",
            };
            let url = format!("https://huggingface.co/{repo}/resolve/main/{}", f.name);
            Ok(ManifestFile {
                name: f.name.clone(),
                role: role.to_string(),
                repo,
                url,
                size_bytes,
                sha256: Some(sha256),
            })
        })
        .collect::<Result<Vec<_>, SkyError>>()?;
    Ok(DownloadManifest {
        model_id: model_id.to_string(),
        files,
    })
}

fn validate_download_url(url: &str) -> Result<(), SkyError> {
    if let Some(rest) = url.strip_prefix("https://") {
        // Downloads from Hugging Face use https; keep the same strictness as
        // loopback URLs (no credentials, query, fragment, or control chars).
        if rest.is_empty()
            || rest.starts_with('/')
            || rest.contains('@')
            || rest.contains('?')
            || rest.contains('#')
            || rest.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(SkyError::Backend(format!(
                "unsupported download URL: {url}"
            )));
        }
        return Ok(());
    }
    if url.starts_with("http://") {
        crate::http::validate_loopback_url(url)?;
        return Ok(());
    }
    Err(SkyError::Backend(format!(
        "unsupported download URL: {url}"
    )))
}

/// Stream bytes to `dest` via a `.part` file, verifying optional sha256/size.
/// Returns the hex sha256 of the written content.
pub fn download_stream(
    reader: &mut dyn Read,
    dest: &Path,
    expected_sha256: Option<&str>,
    expected_size: Option<u64>,
    mut progress: Option<&mut dyn FnMut(u64, u64)>,
) -> Result<String, SkyError> {
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = dest.with_extension("part");
    let result = (|| -> Result<String, SkyError> {
        let mut file = File::create(&tmp)?;
        let mut hasher = Sha256::new();
        let mut buf = [0u8; 64 * 1024];
        let mut done: u64 = 0;
        let total = expected_size.unwrap_or(0);
        loop {
            let n = reader.read(&mut buf)?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            done += n as u64;
            if let Some(cb) = progress.as_deref_mut() {
                cb(done, total);
            }
        }
        file.flush()?;
        file.sync_all().ok();
        let hash = hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        if let Some(expected) = expected_size {
            if done != expected {
                return Err(SkyError::Backend(format!(
                    "download size mismatch: expected {expected}, got {done}"
                )));
            }
        }
        if let Some(expected) = expected_sha256 {
            if !hash.eq_ignore_ascii_case(expected.trim()) {
                return Err(SkyError::Backend(format!(
                    "download checksum mismatch: expected {expected}, got {hash}"
                )));
            }
        }
        drop(file);
        std::fs::rename(&tmp, dest)?;
        Ok(hash)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Download one file with optional checksum and progress callback. Existing
/// files with a matching hash (or size when no hash is given) are reused.
#[allow(clippy::too_many_arguments)]
pub fn download_file(
    url: &str,
    dest: &Path,
    expected_sha256: Option<&str>,
    expected_size: Option<u64>,
    progress: Option<&mut dyn FnMut(u64, u64)>,
) -> Result<PathBuf, SkyError> {
    validate_download_url(url)?;
    if dest.is_file() {
        let ok = match (expected_sha256, expected_size) {
            (Some(hash), Some(size)) => {
                std::fs::metadata(dest)
                    .map(|m| m.len() == size)
                    .unwrap_or(false)
                    && sha256_file(dest)
                        .map(|h| h.eq_ignore_ascii_case(hash.trim()))
                        .unwrap_or(false)
            }
            (Some(hash), None) => sha256_file(dest)
                .map(|h| h.eq_ignore_ascii_case(hash.trim()))
                .unwrap_or(false),
            (None, Some(size)) => std::fs::metadata(dest)
                .map(|m| m.len() == size)
                .unwrap_or(false),
            (None, None) => false,
        };
        if ok {
            return Ok(dest.to_path_buf());
        }
        // A stale/corrupt destination must not survive a failed re-download.
        let _ = std::fs::remove_file(dest);
    }
    let agent = ureq::AgentBuilder::new()
        .redirects(0)
        .timeout_connect(Duration::from_secs(15))
        .timeout_read(Duration::from_secs(120))
        .build();
    let response = match agent.get(url).call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => {
            let note = if (300..400).contains(&code) {
                " (redirects are not allowed)"
            } else {
                ""
            };
            return Err(SkyError::Backend(format!("download HTTP {code}{note}")));
        }
        Err(e) => return Err(SkyError::Backend(format!("download failed: {e}"))),
    };
    if response.status() != 200 {
        let code = response.status();
        let note = if (300..400).contains(&code) {
            " (redirects are not allowed)"
        } else {
            ""
        };
        return Err(SkyError::Backend(format!("download HTTP {code}{note}")));
    }
    // The manifest size is authoritative; only fall back to the server header
    // when the caller did not supply an expected size.
    let len = expected_size.or_else(|| {
        response
            .header("content-length")
            .and_then(|s| s.trim().parse::<u64>().ok())
    });
    let mut reader = response.into_reader();
    download_stream(&mut reader, dest, expected_sha256, len, progress)?;
    Ok(dest.to_path_buf())
}

fn sha256_file(path: &Path) -> Result<String, SkyError> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    std::io::copy(&mut f, &mut h)?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Download all files for a model into `<dir>/<model_id>/`.
pub fn download_model(
    cfg: &ModelsConfig,
    model_id: &str,
    dir: &Path,
    mut progress: Option<&mut dyn FnMut(u64, u64)>,
) -> Result<Vec<PathBuf>, SkyError> {
    let manifest = manifest_for(cfg, model_id)?;
    let mut out = Vec::new();
    let mut forward = |done: u64, total: u64| {
        if let Some(cb) = progress.as_deref_mut() {
            cb(done, total);
        }
    };
    for f in manifest.files {
        let dest = model_path_in(dir, model_id, &f.name);
        let sha256 = f.sha256.as_deref().ok_or_else(|| {
            SkyError::Config(format!(
                "model '{model_id}' file '{}' is missing required sha256",
                f.name
            ))
        })?;
        let path = download_file(
            &f.url,
            &dest,
            Some(sha256),
            Some(f.size_bytes),
            Some(&mut forward),
        )?;
        out.push(path);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::mpsc;

    fn spawn_http_response(
        body: &'static [u8],
        status: &'static str,
        extra_headers: &'static str,
    ) -> (String, mpsc::Receiver<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 2048];
                let _ = stream.read(&mut buf);
                let head = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes());
                let _ = stream.write_all(body);
                let _ = stream.flush();
                let _ = tx.send(());
            }
        });
        (format!("http://127.0.0.1:{port}/model.gguf"), rx)
    }

    fn spawn_http(body: &'static [u8], status: &'static str) -> (String, mpsc::Receiver<()>) {
        spawn_http_response(body, status, "")
    }

    fn parse_models(text: &str) -> ModelsConfig {
        sky_core::config::parse_models_toml(text).unwrap()
    }

    #[test]
    fn manifest_for_builds_hf_urls_and_sizes() {
        let cfg = ModelsConfig::embedded().unwrap();
        let m = manifest_for(&cfg, "lfm3_vl_2b").unwrap();
        assert_eq!(m.model_id, "lfm3_vl_2b");
        assert_eq!(m.files.len(), 2);
        assert_eq!(m.files[0].role, "model");
        assert_eq!(m.files[1].role, "mmproj");
        assert_eq!(
            m.files[0].url,
            "https://huggingface.co/LiquidAI/LFM3-VL-2B-GGUF/resolve/main/LFM3-VL-2B-Q4_K_M.gguf"
        );
        assert!(m.files[0].size_bytes > 1_000_000_000);
        assert!(m.files[0].sha256.is_some());
        assert!(m.files[1].sha256.is_some());
        assert!(manifest_for(&cfg, "missing").is_err());
    }

    #[test]
    fn manifest_for_requires_sha256_on_every_file() {
        let cfg = parse_models(
            r#"
schema = 1
[serving]
runtime = "x"
[models.unhashed]
title = "Unhashed"
role = "text"
license = "MIT"
hf_repo = "example/model"
files = [{ name = "a.gguf", size_mib = 1.5, size_bytes = 1572864, role = "model" }]
[profiles.p]
model = "unhashed"
"#,
        );
        let err = manifest_for(&cfg, "unhashed").unwrap_err();
        assert!(err.to_string().contains("sha256"), "{err}");
        assert!(matches!(err, SkyError::Config(_)));

        let cfg_one_missing = parse_models(
            r#"
schema = 1
[serving]
runtime = "x"
[models.mixed]
title = "Mixed"
role = "text"
license = "MIT"
hf_repo = "example/model"
files = [
  { name = "a.gguf", size_mib = 1.5, size_bytes = 1572864, role = "model", sha256 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" },
  { name = "b.gguf", size_mib = 2.0, size_bytes = 2097152, role = "draft" },
]
[profiles.p]
model = "mixed"
"#,
        );
        let err = manifest_for(&cfg_one_missing, "mixed").unwrap_err();
        assert!(err.to_string().contains("b.gguf"), "{err}");
        assert!(err.to_string().contains("sha256"), "{err}");
    }

    #[test]
    fn manifest_rejects_empty_files_and_bad_hash() {
        let mut cfg = parse_models(
            r#"
schema = 1
[serving]
runtime = "x"
[models.badhash]
title = "Bad hash"
role = "text"
license = "MIT"
hf_repo = "example/model"
files = [{ name = "a.gguf", size_mib = 1.0, size_bytes = 1048576, role = "model", sha256 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa" }]
[profiles.p]
model = "badhash"
"#,
        );
        cfg.models
            .get_mut("badhash")
            .unwrap()
            .files
            .get_mut(0)
            .unwrap()
            .sha256 = Some("abc".into());
        let err = manifest_for(&cfg, "badhash").unwrap_err();
        assert!(err.to_string().contains("sha256"), "{err}");
        let cfg_empty = parse_models(
            r#"
schema = 1
[serving]
runtime = "x"
[models.empty]
title = "Empty"
role = "text"
license = "MIT"
files = []
[profiles.p]
model = "empty"
"#,
        );
        assert!(manifest_for(&cfg_empty, "empty").is_err());
    }

    #[test]
    fn download_verifies_hash_streams_progress_and_skips_existing() {
        let data: &'static [u8] = b"model-bytes-1234567890";
        let hash = Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let (url, rx) = spawn_http(data, "200 OK");
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("nested/model.gguf");
        let mut progress = Vec::new();
        let out = download_file(
            &url,
            &dest,
            Some(&hash),
            Some(data.len() as u64),
            Some(&mut |done, total| progress.push((done, total))),
        )
        .unwrap();
        assert_eq!(out, dest);
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        assert!(!dest.with_extension("part").exists());
        assert_eq!(
            progress.last(),
            Some(&(data.len() as u64, data.len() as u64))
        );
        rx.recv().unwrap();
        // Idempotent second call does not need network.
        download_file(&url, &dest, Some(&hash), Some(data.len() as u64), None).unwrap();
    }

    #[test]
    fn checksum_mismatch_removes_partial_file() {
        let data: &'static [u8] = b"evil-bytes";
        let (url, rx) = spawn_http(data, "200 OK");
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.gguf");
        let wrong = "0".repeat(64);
        let err = download_file(&url, &dest, Some(&wrong), None, None).unwrap_err();
        assert!(err.to_string().contains("checksum"));
        assert!(!dest.exists());
        assert!(!dest.with_extension("part").exists());
        rx.recv().unwrap();
    }

    #[test]
    fn size_mismatch_and_bad_scheme_rejected() {
        let mut reader = std::io::Cursor::new(b"abc".to_vec());
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("x.bin");
        let err = download_stream(&mut reader, &dest, None, Some(10), None).unwrap_err();
        assert!(err.to_string().contains("size"));
        assert!(!dest.exists());
        assert!(download_file("file:///etc/passwd", &dest, None, None, None).is_err());
        assert!(download_file("http://example.com/x", &dest, None, None, None).is_err());
    }

    #[test]
    fn http_error_is_reported_and_paths_are_scoped_by_model() {
        let (url, rx) = spawn_http(b"nope", "404 Not Found");
        let dir = tempfile::tempdir().unwrap();
        let err = download_file(&url, &dir.path().join("m.gguf"), None, None, None).unwrap_err();
        assert!(err.to_string().contains("404"));
        rx.recv().unwrap();
        let p = model_path_in(dir.path(), "lfm3_vl_2b", "mmproj.gguf");
        assert_eq!(p, dir.path().join("lfm3_vl_2b").join("mmproj.gguf"));
    }

    #[test]
    fn download_file_verifies_exact_size_and_removes_partial() {
        let data: &'static [u8] = b"short";
        let hash = Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let (url, rx) = spawn_http(data, "200 OK");
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.gguf");
        let err =
            download_file(&url, &dest, Some(&hash), Some(data.len() as u64 + 1), None).unwrap_err();
        assert!(err.to_string().contains("size"), "{err}");
        assert!(!dest.exists());
        assert!(!dest.with_extension("part").exists());
        rx.recv().unwrap();
    }

    #[test]
    fn download_file_rejects_redirects_without_following() {
        let (url, rx) = spawn_http_response(
            b"",
            "302 Found",
            "Location: http://127.0.0.1:1/elsewhere\r\n",
        );
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.gguf");
        let err = download_file(&url, &dest, None, None, None).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("302") || msg.contains("redirect"), "{msg}");
        assert!(!dest.exists());
        assert!(!dest.with_extension("part").exists());
        rx.recv().unwrap();
    }

    #[test]
    fn download_file_replaces_corrupt_destination_only_after_verification() {
        let data: &'static [u8] = b"model-bytes-1234567890";
        let hash = Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("model.gguf");
        std::fs::write(&dest, b"corrupt").unwrap();
        let (url, rx) = spawn_http(data, "200 OK");
        download_file(&url, &dest, Some(&hash), Some(data.len() as u64), None).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), data);
        rx.recv().unwrap();

        // Corrupt destination + failed checksum: old corrupt dest is removed.
        let dir2 = tempfile::tempdir().unwrap();
        let dest2 = dir2.path().join("model.gguf");
        std::fs::write(&dest2, b"corrupt").unwrap();
        let (url2, rx2) = spawn_http(data, "200 OK");
        let wrong = "f".repeat(64);
        assert!(
            download_file(&url2, &dest2, Some(&wrong), Some(data.len() as u64), None,).is_err()
        );
        assert!(!dest2.exists());
        assert!(!dest2.with_extension("part").exists());
        rx2.recv().unwrap();
    }

    #[test]
    fn download_url_validation_rejects_credentials_and_non_loopback_http() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("x.bin");
        for bad in [
            "http://example.com/x",
            "http://user:pass@127.0.0.1:1/x",
            "http://127.0.0.1:1@evil.com/x",
            "https://huggingface.co/a@b/c",
            "https://huggingface.co/a/c?token=1",
            "file:///etc/passwd",
        ] {
            assert!(
                download_file(bad, &dest, None, None, None).is_err(),
                "{bad}"
            );
        }
    }
}
