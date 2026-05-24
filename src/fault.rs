//! Internal fault-injection hook for crash-recovery testing.
//!
//! [`maybe_abort`] reads the `JIG_FAULT_INJECT` environment variable; if its
//! value equals the given `label`, the process is killed immediately with
//! `std::process::abort()` (SIGABRT). This lets integration tests drive the
//! binary into a real mid-operation crash at a precise, named point and then
//! verify that startup intent recovery cleans up the resulting partial state.
//!
//! This is an internal testing hook, **not** a user-facing feature. It is
//! compiled into release builds (no cargo feature gate) so that the same binary
//! the tests exercise is the one shipped. The runtime cost at each labelled
//! point is a single environment-variable read; when `JIG_FAULT_INJECT` is
//! unset (the normal case) it is effectively free and never aborts.
//!
//! Labels currently in use:
//! - `after_symlink`   — attach: after the mount symlink is created, before VM start.
//! - `after_vm_start`  — attach: after `vm_mgr.start()` returns Ok, before `clear_intent`.
//! - `after_data_removed` — destroy: after the data dir is removed, before clearing the intent / removing meta.
//! - `mid_create`      — create: after the data directory tree is created, before repos are cloned.

/// Abort the process if `JIG_FAULT_INJECT` equals `label`.
///
/// A no-op unless the environment variable is set to exactly `label`. Intended
/// only for tests; see the module docs.
pub fn maybe_abort(label: &str) {
    if let Ok(want) = std::env::var("JIG_FAULT_INJECT") {
        if want == label {
            tracing::error!(label, "JIG_FAULT_INJECT triggered: aborting process");
            std::process::abort();
        }
    }
}
