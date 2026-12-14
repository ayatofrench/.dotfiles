//! Minimal POSIX signal handling for clean daemon shutdown.
//!
//! `SIGINT` and `SIGTERM` handlers simply set a global [`AtomicBool`]; no extra
//! crates are needed. Storing to an atomic is async-signal-safe, and the
//! daemon's poll and accept loops check [`shutdown_requested`] regularly.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

/// Returns `true` once a shutdown has been requested via signal or
/// [`request_shutdown`].
pub fn shutdown_requested() -> bool {
    SHUTDOWN_REQUESTED.load(Ordering::SeqCst)
}

/// Requests a clean daemon shutdown programmatically.
pub fn request_shutdown() {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

/// Clears a previously requested shutdown.
pub fn clear_shutdown_request() {
    SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
}

extern "C" fn handle_signal(_signal: libc::c_int) {
    // Only an atomic store: async-signal-safe.
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
}

/// Installs `handle_signal` for `SIGINT` and `SIGTERM` via `sigaction(2)`.
///
/// Calling this more than once is harmless.
///
/// # Errors
///
/// Returns the OS error if `sigaction` fails for either signal.
pub fn install_signal_handlers() -> io::Result<()> {
    let handler: extern "C" fn(libc::c_int) = handle_signal;
    // SAFETY: `sigaction` is a zero-initialized POD struct; we fill in a valid
    // handler pointer, an empty signal mask, and zero flags, then pass a valid
    // pointer to `sigaction(2)`. The handler only performs an atomic store.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = handler as usize;
        libc::sigemptyset(&mut action.sa_mask);
        action.sa_flags = 0;

        if libc::sigaction(libc::SIGINT, &action, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
        if libc::sigaction(libc::SIGTERM, &action, std::ptr::null_mut()) != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    // The global flag is shared within this test binary, so this is the only
    // test that mutates it and it restores the cleared state before returning.
    #[test]
    fn shutdown_flag_can_be_set_and_cleared_and_handlers_install() {
        clear_shutdown_request();
        assert!(!shutdown_requested());

        request_shutdown();
        assert!(shutdown_requested());

        // Invoke the installed handler directly (equivalent to delivering
        // SIGINT/SIGTERM) and confirm it sets the flag.
        clear_shutdown_request();
        install_signal_handlers().expect("install handlers");
        handle_signal(libc::SIGTERM);
        assert!(shutdown_requested());

        clear_shutdown_request();
        install_signal_handlers().expect("re-install handlers is harmless");
        assert!(!shutdown_requested());
    }
}
