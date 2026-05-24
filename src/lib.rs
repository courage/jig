pub mod cli;
pub mod commands;
pub mod completions;
pub mod config;
pub mod error;
pub mod exec;
pub mod fault;
pub mod fs;
pub mod intent;
pub mod lock;
pub mod logging;
pub mod types;

use std::sync::atomic::{AtomicBool, Ordering};

static INTERRUPTED: AtomicBool = AtomicBool::new(false);

/// Install the Ctrl-C handler. Call once from main.
///
/// First Ctrl-C sets an atomic flag; subsequent calls to [`check_interrupted`]
/// will return `Err(Interrupted)`. Second Ctrl-C aborts immediately with no
/// cleanup (no destructors, no races).
pub fn install_signal_handler() {
    let _ = ctrlc::set_handler(|| {
        if INTERRUPTED.swap(true, Ordering::SeqCst) {
            // Second Ctrl-C: abort immediately (no cleanup, no destructors)
            std::process::abort();
        }
    });
}

/// Check if the process was interrupted by Ctrl-C.
///
/// Call this between major operation steps as a cooperative cancellation point.
/// Returns `Err(Interrupted)` if the flag is set, allowing normal error
/// propagation and lock cleanup via Drop.
pub fn check_interrupted() -> Result<(), error::JigError> {
    if INTERRUPTED.load(Ordering::SeqCst) {
        Err(error::JigError::Interrupted)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod lifecycle_tests;
