use std::sync::OnceLock;

use edgepad::proxy::StopToken;
use nix::errno::Errno;
use nix::sys::signal::{sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal};

use super::ReloadToken;

// The handlers and their nonblocking eventfd live for the process lifetime.
static SIGNALS: OnceLock<(StopToken, ReloadToken)> = OnceLock::new();

pub(super) fn install_daemon_signal_handlers(
    stop: StopToken,
    reload: ReloadToken,
) -> Result<(), String> {
    SIGNALS
        .set((stop, reload))
        .map_err(|_| "daemon signal handlers already installed")?;
    let action = SigAction::new(
        SigHandler::Handler(handle_daemon_signal),
        SaFlags::SA_RESTART,
        SigSet::empty(),
    );
    for signal in [Signal::SIGINT, Signal::SIGTERM, Signal::SIGHUP] {
        unsafe { sigaction(signal, &action) }.map_err(|err| {
            format!("failed to install daemon signal handler for {signal}: {err}")
        })?;
    }
    Ok(())
}

extern "C" fn handle_daemon_signal(signal: libc::c_int) {
    let saved_errno = Errno::last_raw();
    if let Some((stop, reload)) = SIGNALS.get() {
        if signal == libc::SIGHUP {
            reload.request();
            stop.wake();
        } else {
            stop.stop();
        }
    }
    Errno::set_raw(saved_errno);
}
