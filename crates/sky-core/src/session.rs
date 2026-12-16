//! Monotonic session epoch used to invalidate in-flight work on Stop / Esc /
//! barge-in / takeover / new turn. Every awaited step captures a guard and
//! re-checks it before side effects.

use crate::error::SkyError;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct Session {
    epoch: Arc<AtomicU64>,
}

impl Default for Session {
    fn default() -> Self {
        Self::new()
    }
}

impl Session {
    pub fn new() -> Self {
        Self {
            epoch: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn current(&self) -> u64 {
        self.epoch.load(Ordering::SeqCst)
    }

    /// Invalidate all work started before this call. Returns the new epoch.
    pub fn bump(&self) -> u64 {
        self.epoch.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub fn guard(&self) -> EpochGuard {
        EpochGuard {
            session: self.clone(),
            epoch: self.current(),
        }
    }

    pub fn is_current(&self, epoch: u64) -> bool {
        self.current() == epoch
    }
}

#[derive(Debug, Clone)]
pub struct EpochGuard {
    session: Session,
    epoch: u64,
}

impl EpochGuard {
    pub fn epoch(&self) -> u64 {
        self.epoch
    }

    pub fn is_current(&self) -> bool {
        self.session.is_current(self.epoch)
    }

    /// Return `Err(SkyError::Cancelled)` if a Stop/takeover/new turn occurred.
    pub fn check(&self) -> Result<(), SkyError> {
        if self.is_current() {
            Ok(())
        } else {
            Err(SkyError::Cancelled)
        }
    }

    /// Run `f` only if the epoch is still current, checking immediately before.
    pub fn run_if_current<T>(&self, f: impl FnOnce() -> T) -> Result<T, SkyError> {
        self.check()?;
        Ok(f())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bump_invalidates_guards() {
        let s = Session::new();
        let g1 = s.guard();
        assert!(g1.is_current());
        assert!(g1.check().is_ok());
        let e = s.bump();
        assert_eq!(e, 2);
        assert!(matches!(g1.check(), Err(SkyError::Cancelled)));
        assert!(g1.run_if_current(|| 42).is_err());
        let g2 = s.guard();
        assert_eq!(g2.epoch(), 2);
        assert!(matches!(g2.run_if_current(|| 42), Ok(42)));
    }

    #[test]
    fn cloned_session_shares_epoch() {
        let a = Session::new();
        let b = a.clone();
        let g = a.guard();
        b.bump();
        assert!(!g.is_current());
    }

    #[test]
    fn concurrent_bumps_are_monotonic() {
        use std::thread;
        let s = Session::new();
        let mut handles = Vec::new();
        for _ in 0..8 {
            let s = s.clone();
            handles.push(thread::spawn(move || {
                for _ in 0..100 {
                    s.bump();
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        assert_eq!(s.current(), 1 + 8 * 100);
    }
}
