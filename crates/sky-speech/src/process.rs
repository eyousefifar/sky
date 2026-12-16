//! Small process-spawn helper.

use std::io;
use std::process::{Child, Command};
use std::thread;
use std::time::Duration;

/// Spawn a child process, retrying briefly on Linux `ETXTBSY` (error 26).
///
/// A freshly written sidecar script/binary can transiently return ETXTBSY
/// when another thread forks while the file's write descriptor is open. A
/// short retry makes both tests and first-run sidecars reliable.
pub(crate) fn spawn_retry(command: &mut Command) -> io::Result<Child> {
    for attempt in 0..25 {
        match command.spawn() {
            Ok(child) => return Ok(child),
            Err(e) if e.raw_os_error() == Some(26) && attempt < 24 => {
                thread::sleep(Duration::from_millis(2));
            }
            Err(e) => return Err(e),
        }
    }
    unreachable!("loop returns on the final attempt")
}
