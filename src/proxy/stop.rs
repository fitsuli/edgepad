use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

use nix::errno::Errno;
use nix::sys::eventfd::{EfdFlags, EventFd};

use crate::device::wait_for_fd_readable;

#[derive(Debug, Clone)]
pub struct StopToken(Arc<StopState>);

#[derive(Debug)]
struct StopState {
    stopped: AtomicBool,
    wakeup: nix::Result<EventFd>,
}

impl Default for StopToken {
    fn default() -> Self {
        Self::new()
    }
}

impl StopToken {
    pub fn new() -> Self {
        Self(Arc::new(StopState {
            stopped: AtomicBool::new(false),
            wakeup: EventFd::from_flags(EfdFlags::EFD_CLOEXEC | EfdFlags::EFD_NONBLOCK),
        }))
    }

    pub fn stop(&self) {
        self.0.stopped.store(true, Ordering::SeqCst);
        self.wake();
    }

    pub fn is_stopped(&self) -> bool {
        self.0.stopped.load(Ordering::SeqCst)
    }

    /// Interrupt the proxy's wait to check for a pending reload.
    /// Called from signal handlers. Only a nonblocking write is safe here.
    pub fn wake(&self) {
        if let Ok(fd) = &self.0.wakeup {
            while fd.arm() == Err(Errno::EINTR) {}
        }
    }

    /// Wait for a stop, reload or startup retry timeout.
    pub fn wait_timeout(&self, timeout: Duration) -> io::Result<()> {
        if wait_for_fd_readable(self.wakeup_fd()?, timeout)? {
            self.consume_wakeup()?;
        }
        Ok(())
    }

    pub(super) fn wakeup_fd(&self) -> io::Result<RawFd> {
        Ok(self.0.wakeup.as_ref().map_err(|err| *err)?.as_raw_fd())
    }

    pub(super) fn consume_wakeup(&self) -> io::Result<()> {
        if self.is_stopped() {
            return Ok(());
        }
        let fd = self.0.wakeup.as_ref().map_err(|err| *err)?;
        loop {
            match fd.read() {
                Ok(_) | Err(Errno::EAGAIN) => break,
                Err(Errno::EINTR) => continue,
                Err(err) => return Err(err.into()),
            }
        }
        // A stop racing the read must stay visible to other token holders.
        if self.is_stopped() {
            self.wake();
        }
        Ok(())
    }
}
