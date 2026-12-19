//! Single-instance IPC over a Unix domain socket (`sky --toggle/--stop/--quit`)
//! for COSMIC custom shortcuts and hotkey bindings.

use sky_core::SkyError;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IpcCommand {
    Toggle,
    Show,
    Hide,
    Stop,
    Quit,
    Ping,
}

impl IpcCommand {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "toggle" => Some(IpcCommand::Toggle),
            "show" => Some(IpcCommand::Show),
            "hide" => Some(IpcCommand::Hide),
            "stop" => Some(IpcCommand::Stop),
            "quit" => Some(IpcCommand::Quit),
            "ping" => Some(IpcCommand::Ping),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            IpcCommand::Toggle => "toggle",
            IpcCommand::Show => "show",
            IpcCommand::Hide => "hide",
            IpcCommand::Stop => "stop",
            IpcCommand::Quit => "quit",
            IpcCommand::Ping => "ping",
        }
    }
}

pub fn default_socket_path() -> PathBuf {
    if let Ok(dir) = std::env::var("XDG_RUNTIME_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("sky.sock");
        }
    }
    let uid = unsafe { libc_getuid() };
    std::env::temp_dir().join(format!("sky-{uid}.sock"))
}

// Avoid a libc dependency just for getuid on Unix.
extern "C" {
    #[link_name = "getuid"]
    fn libc_getuid() -> u32;
}

pub struct IpcServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
    rx: Receiver<IpcCommand>,
}

impl IpcServer {
    /// Bind the socket (removing a stale socket if no server answers) and start
    /// the accept thread.
    pub fn bind(path: impl Into<PathBuf>) -> Result<Self, SkyError> {
        let path = path.into();
        if path.exists() {
            // If a live server answers, refuse to steal the path.
            if UnixStream::connect(&path).is_ok() {
                return Err(SkyError::Backend(format!(
                    "another sky instance is listening at {}",
                    path.display()
                )));
            }
            let _ = std::fs::remove_file(&path);
        }
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let listener = UnixListener::bind(&path)
            .map_err(|e| SkyError::Backend(format!("bind {}: {e}", path.display())))?;
        // Owner-only IPC: on the /tmp fallback any local user could otherwise
        // connect and toggle/hide/stop/quit the app. Private runtime dirs are
        // already 0700, but tightening the socket makes the fallback safe too.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| SkyError::Backend(format!("chmod {}: {e}", path.display())))?;
        listener
            .set_nonblocking(true)
            .map_err(|e| SkyError::Backend(format!("nonblocking: {e}")))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop_flag = stop.clone();
        let (tx, rx) = mpsc::channel();
        let handle = std::thread::Builder::new()
            .name("sky-ipc".into())
            .spawn(move || {
                while !stop_flag.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => handle_connection(stream, &tx),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        Err(_) => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
            })
            .map_err(|e| SkyError::Backend(format!("spawn ipc thread: {e}")))?;
        Ok(Self {
            path,
            stop,
            handle: Some(handle),
            rx,
        })
    }

    pub fn bind_default() -> Result<Self, SkyError> {
        Self::bind(default_socket_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn try_recv(&self) -> Option<IpcCommand> {
        self.rx.try_recv().ok()
    }

    pub fn recv_timeout(&self, timeout: Duration) -> Result<IpcCommand, RecvTimeoutError> {
        self.rx.recv_timeout(timeout)
    }

    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.path);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn handle_connection(stream: UnixStream, tx: &mpsc::Sender<IpcCommand>) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    if reader.read_line(&mut line).is_err() {
        return;
    }
    match IpcCommand::parse(&line) {
        Some(IpcCommand::Ping) => {
            let _ = writer.write_all(b"pong\n");
        }
        Some(cmd) => {
            let _ = tx.send(cmd);
            let _ = writer.write_all(b"ok\n");
        }
        None => {
            let _ = writer.write_all(b"error unknown command\n");
        }
    }
    let _ = writer.flush();
}

pub struct IpcClient;

impl IpcClient {
    pub fn send(path: &Path, command: IpcCommand) -> Result<String, SkyError> {
        IpcClient::send_raw(path, command.as_str())
    }

    pub fn send_raw(path: &Path, command: &str) -> Result<String, SkyError> {
        let mut stream = UnixStream::connect(path)
            .map_err(|e| SkyError::Backend(format!("connect {}: {e}", path.display())))?;
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| SkyError::Backend(e.to_string()))?;
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .map_err(|e| SkyError::Backend(e.to_string()))?;
        stream
            .write_all(format!("{}\n", command.trim()).as_bytes())
            .map_err(|e| SkyError::Backend(e.to_string()))?;
        stream
            .flush()
            .map_err(|e| SkyError::Backend(e.to_string()))?;
        let mut reply = String::new();
        BufReader::new(stream)
            .read_line(&mut reply)
            .map_err(|e| SkyError::Backend(e.to_string()))?;
        Ok(reply.trim().to_string())
    }

    pub fn send_default(command: IpcCommand) -> Result<String, SkyError> {
        Self::send(&default_socket_path(), command)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_parse_and_format() {
        assert_eq!(IpcCommand::parse(" toggle\n"), Some(IpcCommand::Toggle));
        assert_eq!(IpcCommand::parse("QUIT"), Some(IpcCommand::Quit));
        assert_eq!(IpcCommand::parse("bogus"), None);
        for c in [
            IpcCommand::Toggle,
            IpcCommand::Show,
            IpcCommand::Hide,
            IpcCommand::Stop,
            IpcCommand::Quit,
            IpcCommand::Ping,
        ] {
            assert_eq!(IpcCommand::parse(c.as_str()), Some(c));
        }
    }

    #[test]
    fn server_client_round_trip_and_shutdown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sky-test.sock");
        let mut server = IpcServer::bind(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "IPC socket must be owner-only");
        assert_eq!(IpcClient::send(&path, IpcCommand::Ping).unwrap(), "pong");
        assert_eq!(IpcClient::send(&path, IpcCommand::Toggle).unwrap(), "ok");
        assert_eq!(
            server.recv_timeout(Duration::from_secs(1)).unwrap(),
            IpcCommand::Toggle
        );
        assert_eq!(IpcClient::send(&path, IpcCommand::Stop).unwrap(), "ok");
        assert_eq!(
            server.recv_timeout(Duration::from_secs(1)).unwrap(),
            IpcCommand::Stop
        );
        assert_eq!(
            IpcClient::send_raw(&path, "bogus").unwrap(),
            "error unknown command"
        );
        // Second server cannot steal a live socket.
        assert!(IpcServer::bind(&path).is_err());
        server.shutdown();
        assert!(!path.exists());
        assert!(IpcClient::send(&path, IpcCommand::Toggle).is_err());
    }

    #[test]
    fn stale_socket_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stale.sock");
        std::fs::write(&path, b"not a socket").unwrap();
        let mut server = IpcServer::bind(&path).unwrap();
        assert_eq!(IpcClient::send(&path, IpcCommand::Hide).unwrap(), "ok");
        assert_eq!(
            server.recv_timeout(Duration::from_secs(1)).unwrap(),
            IpcCommand::Hide
        );
        server.shutdown();
    }

    #[test]
    fn stale_unix_socket_file_is_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dead.sock");
        {
            // Bind and drop the listener without cleaning up the socket path.
            let _listener = UnixListener::bind(&path).unwrap();
        }
        assert!(path.exists());
        assert!(IpcClient::send(&path, IpcCommand::Ping).is_err());
        let mut server = IpcServer::bind(&path).unwrap();
        assert_eq!(IpcClient::send(&path, IpcCommand::Ping).unwrap(), "pong");
        assert_eq!(IpcClient::send(&path, IpcCommand::Show).unwrap(), "ok");
        assert_eq!(
            server.recv_timeout(Duration::from_secs(1)).unwrap(),
            IpcCommand::Show
        );
        server.shutdown();
        assert!(!path.exists());
    }

    #[test]
    fn missing_socket_returns_clear_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("does-not-exist.sock");
        let err = IpcClient::send(&path, IpcCommand::Toggle).unwrap_err();
        assert!(
            err.to_string().contains("connect"),
            "unexpected error: {err}"
        );
        assert!(!path.exists());
    }

    #[test]
    fn quit_and_unknown_commands_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cmd.sock");
        let mut server = IpcServer::bind(&path).unwrap();
        assert_eq!(IpcClient::send(&path, IpcCommand::Quit).unwrap(), "ok");
        assert_eq!(
            server.recv_timeout(Duration::from_secs(1)).unwrap(),
            IpcCommand::Quit
        );
        assert_eq!(IpcClient::send_raw(&path, "  toggle  ").unwrap(), "ok");
        assert_eq!(
            server.recv_timeout(Duration::from_secs(1)).unwrap(),
            IpcCommand::Toggle
        );
        assert_eq!(
            IpcClient::send_raw(&path, "nope").unwrap(),
            "error unknown command"
        );
        assert!(server.try_recv().is_none());
        server.shutdown();
    }
}
