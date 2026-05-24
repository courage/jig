//! Stateful lifecycle tests — Hughes' state-machine approach, made adversarial.
//!
//! A `Model` tracks the expected set of jigs and VM→jig attachments. proptest
//! generates a sequence of abstract [`Op`]s; each op is interpreted against the
//! *live* model + system:
//!
//! * **Legal** ops are applied to the real system and to the model, then the five
//!   on-disk invariants in [`check_invariants`] are asserted.
//! * **Illegal** ops (precondition violations) are issued against the real system
//!   and asserted to fail with the *exact* [`JigError`] variant the command source
//!   returns. An illegal op must leave the model unchanged, so the same invariants
//!   must still hold afterwards (they encode "disk matches model").
//!
//! The model is deliberately **single-threaded**: Phase 1 collapsed locking to a
//! single global lock, so there is no interleaving of operations to model — this
//! matches the real concurrency model rather than implying a richer one.
//!
//! Porting from the old hand-rolled `StdRng` + fixed-seed loop to `proptest!` means
//! a failing sequence now **shrinks** to a minimal counterexample.

use crate::cli::OutputFormat;
use crate::commands;
use crate::config::Config;
use crate::error::JigError;
use crate::exec::test_support::TestVmManager;
use crate::intent;
use crate::types::JigPaths;
use proptest::prelude::*;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use tempfile::TempDir;

// ============================================================================
// Model — abstract representation of expected state
// ============================================================================

#[derive(Debug, Clone)]
struct Model {
    /// Known jigs.
    jigs: HashSet<String>,
    /// VM → jig attachments.
    vm_to_jig: HashMap<String, String>,
}

impl Model {
    fn new() -> Self {
        Model {
            jigs: HashSet::new(),
            vm_to_jig: HashMap::new(),
        }
    }

    fn jig_exists(&self, name: &str) -> bool {
        self.jigs.contains(name)
    }

    fn vm_attached_to(&self, jig: &str) -> Option<&String> {
        self.vm_to_jig
            .iter()
            .find(|(_, b)| b.as_str() == jig)
            .map(|(vm, _)| vm)
    }

    fn vm_is_free(&self, vm: &str) -> bool {
        !self.vm_to_jig.contains_key(vm)
    }

    fn detached_jigs(&self) -> Vec<String> {
        self.jigs
            .iter()
            .filter(|n| self.vm_attached_to(n).is_none())
            .cloned()
            .collect()
    }

    fn attached_jigs(&self) -> Vec<String> {
        self.jigs
            .iter()
            .filter(|n| self.vm_attached_to(n).is_some())
            .cloned()
            .collect()
    }
}

// ============================================================================
// System under test
// ============================================================================

struct TestHarness {
    config: Config,
    vm_mgr: TestVmManager,
    _root_dir: TempDir,
    _mount_dir: TempDir,
    /// Fixture git repo for creating jigs.
    fixture_repo: PathBuf,
    _fixtures_dir: TempDir,
}

impl TestHarness {
    fn new() -> Self {
        let root_dir = TempDir::new().unwrap();
        let mount_dir = TempDir::new().unwrap();
        let fixtures_dir = TempDir::new().unwrap();
        let fixture_repo = create_fixture_repo(fixtures_dir.path());

        let config = Config {
            root: root_dir.path().to_owned(),
            mount_dir: mount_dir.path().to_owned(),
            vmm: Default::default(),
        };

        // Ensure root dirs exist
        std::fs::create_dir_all(config.root.join("meta")).unwrap();
        std::fs::create_dir_all(config.root.join("data")).unwrap();

        TestHarness {
            config,
            vm_mgr: TestVmManager::new(),
            _root_dir: root_dir,
            _mount_dir: mount_dir,
            fixture_repo,
            _fixtures_dir: fixtures_dir,
        }
    }

    fn repo_spec(&self) -> String {
        format!("{}:rw", self.fixture_repo.display())
    }
}

fn create_fixture_repo(dir: &std::path::Path) -> PathBuf {
    let repo = dir.join("fixture-repo");
    std::fs::create_dir_all(&repo).unwrap();
    // Pass git identity via `-c` flags so the test does not depend on a global
    // gitconfig (the nix-build sandbox has none).
    std::process::Command::new("git")
        .args(["init", "--initial-branch=main"])
        .current_dir(&repo)
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["config", "user.email", "test@test.com"])
        .current_dir(&repo)
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["config", "user.name", "Test"])
        .current_dir(&repo)
        .output()
        .unwrap();
    std::fs::write(repo.join("README.md"), "# fixture\n").unwrap();
    std::process::Command::new("git")
        .args(["add", "."])
        .current_dir(&repo)
        .output()
        .unwrap();
    std::process::Command::new("git")
        .args(["commit", "-m", "init"])
        .current_dir(&repo)
        .output()
        .unwrap();
    repo
}

// ============================================================================
// Concrete commands (legal moves) — operations that mutate state
// ============================================================================

#[derive(Debug, Clone)]
enum Cmd {
    Create { name: String },
    Destroy { name: String },
    AttachVm { jig: String, vm: String },
    DetachVm { jig: String },
    Fork { source: String, new_name: String },
    Doctor,
}

/// Execute a legal command against the real system, expecting success.
fn execute_legal(cmd: &Cmd, harness: &TestHarness) {
    let format = OutputFormat::Human;
    match cmd {
        Cmd::Create { name } => {
            commands::create::run(
                &harness.config,
                name,
                None,
                &[harness.repo_spec()],
                None,
                &format,
            )
            .unwrap_or_else(|e| panic!("create {name} failed: {e}"));
        }
        Cmd::Destroy { name } => {
            commands::destroy::run(&harness.config, name, true, &format)
                .unwrap_or_else(|e| panic!("destroy {name} failed: {e}"));
        }
        Cmd::AttachVm { jig, vm } => {
            commands::attach::run_with_vm_manager(
                &harness.config,
                jig,
                vm,
                &harness.vm_mgr,
                &format,
            )
            .unwrap_or_else(|e| panic!("attach {jig} {vm} failed: {e}"));
        }
        Cmd::DetachVm { jig } => {
            commands::detach::run_with_vm_manager(
                &harness.config,
                jig,
                None,
                &harness.vm_mgr,
                &format,
            )
            .unwrap_or_else(|e| panic!("detach {jig} failed: {e}"));
        }
        Cmd::Fork { source, new_name } => {
            commands::fork::run(&harness.config, source, new_name, None, &format)
                .unwrap_or_else(|e| panic!("fork {source} -> {new_name} failed: {e}"));
        }
        Cmd::Doctor => {
            commands::doctor::run(&harness.config, false, &format)
                .unwrap_or_else(|e| panic!("doctor failed: {e}"));
        }
    }
}

/// Apply a legal command's effect to the model.
fn apply_to_model(cmd: &Cmd, model: &mut Model) {
    match cmd {
        Cmd::Create { name } => {
            model.jigs.insert(name.clone());
        }
        Cmd::Destroy { name } => {
            model.jigs.remove(name);
        }
        Cmd::AttachVm { jig, vm } => {
            model.vm_to_jig.insert(vm.clone(), jig.clone());
        }
        Cmd::DetachVm { jig } => {
            let vm = model
                .vm_attached_to(jig)
                .cloned()
                .expect("detach requires attachment");
            model.vm_to_jig.remove(&vm);
        }
        Cmd::Fork { new_name, .. } => {
            model.jigs.insert(new_name.clone());
        }
        Cmd::Doctor => {}
    }
}

// ============================================================================
// Illegal moves — each must be rejected with a specific JigError variant
// ============================================================================

/// The expected failure category for an illegal move. We match on the concrete
/// `JigError` variant so a change in production behaviour (e.g. a different
/// variant) fails the test loudly rather than silently passing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpectedErr {
    /// Attach a VM already attached to a *different* jig.
    VmAlreadyAttached,
    /// Attach a second VM to a jig that already has one.
    JigAlreadyHasVm,
    /// Destroy a jig with a VM attached.
    VmAttached,
    /// Create / fork onto a name that already exists.
    JigExists,
    /// Operate on a jig that does not exist.
    JigNotFound,
    /// Detach a jig that has no VM attached.
    NoVmAttached,
}

/// Assert that `result` is the expected error variant. Returns the rendered error
/// in `Ok` panics via `prop_assert`-style failure is not available here (this is
/// called from inside `proptest!`), so we panic on mismatch — proptest treats a
/// panic in the body as a failing case and shrinks it.
fn assert_rejected(result: Result<(), JigError>, expected: ExpectedErr, ctx: &str) {
    match (&result, expected) {
        (Err(JigError::VmAlreadyAttached { .. }), ExpectedErr::VmAlreadyAttached)
        | (Err(JigError::JigAlreadyHasVm { .. }), ExpectedErr::JigAlreadyHasVm)
        | (Err(JigError::VmAttached { .. }), ExpectedErr::VmAttached)
        | (Err(JigError::JigExists { .. }), ExpectedErr::JigExists)
        | (Err(JigError::JigNotFound { .. }), ExpectedErr::JigNotFound)
        | (Err(JigError::NoVmAttached { .. }), ExpectedErr::NoVmAttached) => {}
        (Ok(()), _) => panic!("{ctx}: expected {expected:?} but command SUCCEEDED"),
        (Err(other), _) => {
            panic!("{ctx}: expected {expected:?} but got {other:?}")
        }
    }
}

// ============================================================================
// Invariant checks — run after every step (Hughes' approach)
// ============================================================================

fn check_invariants(model: &Model, harness: &TestHarness, step: usize, ctx: &str) {
    let root = &harness.config.root;
    let mount = &harness.config.mount_dir;

    // Invariant 1: metadata ↔ data consistency
    // Every jig in the model has both a meta file and a data dir.
    for name in &model.jigs {
        let paths = JigPaths::new(root, name);
        assert!(
            paths.meta_file.exists(),
            "step {step} ({ctx}): meta file missing for jig {name}"
        );
        assert!(
            paths.data_dir.is_dir(),
            "step {step} ({ctx}): data dir missing for jig {name}"
        );
    }

    // Invariant 2: no orphaned meta or data
    // Every meta file on disk corresponds to a jig in the model.
    let meta_dir = root.join("meta");
    if meta_dir.exists() {
        for entry in std::fs::read_dir(&meta_dir).unwrap().flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) == Some("toml") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    // Skip lock files
                    if stem.starts_with('.') {
                        continue;
                    }
                    assert!(
                        model.jig_exists(stem),
                        "step {step} ({ctx}): orphaned meta file for {stem}"
                    );
                }
            }
        }
    }

    let data_dir = root.join("data");
    if data_dir.exists() {
        for entry in std::fs::read_dir(&data_dir).unwrap().flatten() {
            if entry.path().is_dir() {
                let name = entry.file_name().to_string_lossy().to_string();
                assert!(
                    model.jig_exists(&name),
                    "step {step} ({ctx}): orphaned data dir for {name}"
                );
            }
        }
    }

    // Invariant 3: symlink validity
    // Every VM→jig attachment in the model corresponds to a valid symlink.
    for (vm, jig) in &model.vm_to_jig {
        let link = mount.join(vm);
        assert!(
            link.is_symlink(),
            "step {step} ({ctx}): expected symlink for VM {vm} -> jig {jig}"
        );
        let target = std::fs::read_link(&link).unwrap();
        let expected = JigPaths::new(root, jig).data_dir;
        assert_eq!(
            target, expected,
            "step {step} ({ctx}): symlink target mismatch for VM {vm}"
        );
    }

    // No symlinks exist for VMs not in the model
    if mount.exists() {
        let expected_vms: HashSet<_> = model.vm_to_jig.keys().cloned().collect();
        for entry in std::fs::read_dir(mount).unwrap().flatten() {
            let path = entry.path();
            if path.is_symlink() {
                let name = entry.file_name().to_string_lossy().to_string();
                assert!(
                    expected_vms.contains(&name),
                    "step {step} ({ctx}): unexpected symlink for VM {name}"
                );
            }
        }
    }

    // Invariant 4: directory structure completeness
    for name in &model.jigs {
        let paths = JigPaths::new(root, name);
        assert!(
            paths.repos_writable.is_dir(),
            "step {step}: missing repos/writable for {name}"
        );
        assert!(
            paths.repos_readonly.is_dir(),
            "step {step}: missing repos/readonly for {name}"
        );
        assert!(
            paths.artifacts.is_dir(),
            "step {step}: missing artifacts for {name}"
        );
        assert!(
            paths.workspaces.is_dir(),
            "step {step}: missing workspaces for {name}"
        );
    }

    // Invariant 5: no stale intent logs
    let stale = intent::check_stale_intents(root).unwrap();
    assert!(
        stale.is_empty(),
        "step {step} ({ctx}): stale intent logs found: {stale:?}"
    );
}

// ============================================================================
// Abstract operation requests — what proptest generates
// ============================================================================

/// Fixed, bounded name pools so generation stays small and shrinkable. Indices
/// are taken modulo the pool size in the interpreter.
const NUM_JIG_SLOTS: usize = 6;
const NUM_VM_SLOTS: usize = 3;

fn jig_name(i: usize) -> String {
    format!("jig-{}", i % NUM_JIG_SLOTS)
}

fn vm_name(i: usize) -> String {
    format!("vm-{}", i % NUM_VM_SLOTS)
}

/// An abstract op request. The interpreter resolves each against the live model:
/// legal-intent ops are made legal by picking a suitable target (and skipped if no
/// target exists); illegal-intent ops are made illegal (and skipped if the system
/// can't currently be driven into that error, e.g. "double create" with no jigs).
#[derive(Debug, Clone)]
enum Op {
    // --- Legal-intent ops (interpreter picks a precondition-satisfying target) ---
    Create { slot: usize },
    Destroy { which: usize },
    Attach { which: usize, vm: usize },
    Detach { which: usize },
    Fork { src: usize, slot: usize },
    Doctor,

    // --- Illegal-intent ops (interpreter drives the system into a rejection) ---
    /// Attach a VM that is already attached to another jig.
    IllegalAttachBusyVm,
    /// Attach a second VM to a jig that already has one.
    IllegalAttachBusyJig,
    /// Destroy a jig that has a VM attached.
    IllegalDestroyAttached,
    /// Create a jig whose name already exists.
    IllegalDoubleCreate,
    /// Fork onto an existing name.
    IllegalForkExisting,
    /// Destroy a jig that does not exist.
    IllegalDestroyMissing { slot: usize },
    /// Attach to a jig that does not exist.
    IllegalAttachMissing { slot: usize, vm: usize },
    /// Detach a jig that does not exist.
    IllegalDetachMissing { slot: usize },
    /// Detach a jig that has no VM attached.
    IllegalDetachNoVm,
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        // Weight legal ops higher so sequences make progress and reach states
        // where illegal moves are meaningful.
        3 => (0..NUM_JIG_SLOTS).prop_map(|slot| Op::Create { slot }),
        2 => any::<usize>().prop_map(|which| Op::Attach { which, vm: which % NUM_VM_SLOTS }),
        2 => any::<usize>().prop_map(|which| Op::Detach { which }),
        1 => any::<usize>().prop_map(|which| Op::Destroy { which }),
        2 => (any::<usize>(), 0..NUM_JIG_SLOTS).prop_map(|(src, slot)| Op::Fork { src, slot }),
        1 => Just(Op::Doctor),
        // Illegal ops.
        1 => Just(Op::IllegalAttachBusyVm),
        1 => Just(Op::IllegalAttachBusyJig),
        1 => Just(Op::IllegalDestroyAttached),
        1 => Just(Op::IllegalDoubleCreate),
        1 => Just(Op::IllegalForkExisting),
        1 => (0..NUM_JIG_SLOTS).prop_map(|slot| Op::IllegalDestroyMissing { slot }),
        1 => (0..NUM_JIG_SLOTS, 0..NUM_VM_SLOTS)
            .prop_map(|(slot, vm)| Op::IllegalAttachMissing { slot, vm }),
        1 => (0..NUM_JIG_SLOTS).prop_map(|slot| Op::IllegalDetachMissing { slot }),
        1 => Just(Op::IllegalDetachNoVm),
    ]
}

/// Pick the first name from `pool` not in `model.jigs`, if any.
fn free_slot(model: &Model) -> Option<String> {
    (0..NUM_JIG_SLOTS)
        .map(jig_name)
        .find(|n| !model.jig_exists(n))
}

/// Pick a jig name that is NOT in the model (for "nonexistent jig" ops).
fn missing_jig(model: &Model, slot: usize) -> Option<String> {
    (0..NUM_JIG_SLOTS)
        .map(|i| jig_name(slot + i))
        .find(|n| !model.jig_exists(n))
}

fn free_vm(model: &Model) -> Option<String> {
    (0..NUM_VM_SLOTS).map(vm_name).find(|v| model.vm_is_free(v))
}

/// Interpret one abstract op against the live model + harness.
///
/// Returns `true` if the op did something (legal applied, or illegal asserted),
/// `false` if it was a no-op because the precondition for the move could not be
/// arranged in the current state (e.g. "double create" with zero jigs).
fn interpret(op: &Op, model: &mut Model, harness: &TestHarness) -> bool {
    let format = OutputFormat::Human;
    match op {
        // ---- Legal-intent ops ----
        Op::Create { slot } => match free_slot(model) {
            Some(_) => {
                // Resolve relative to `slot` for variety, falling back to any free.
                let name = (0..NUM_JIG_SLOTS)
                    .map(|i| jig_name(slot + i))
                    .find(|n| !model.jig_exists(n))
                    .unwrap();
                let cmd = Cmd::Create { name };
                execute_legal(&cmd, harness);
                apply_to_model(&cmd, model);
                true
            }
            None => false,
        },
        Op::Destroy { which } => {
            let detached = model.detached_jigs();
            if detached.is_empty() {
                return false;
            }
            let name = detached[which % detached.len()].clone();
            let cmd = Cmd::Destroy { name };
            execute_legal(&cmd, harness);
            apply_to_model(&cmd, model);
            true
        }
        Op::Attach { which, vm } => {
            let detached = model.detached_jigs();
            if detached.is_empty() {
                return false;
            }
            let Some(free) = (0..NUM_VM_SLOTS)
                .map(|i| vm_name(vm + i))
                .find(|v| model.vm_is_free(v))
            else {
                return false;
            };
            let jig = detached[which % detached.len()].clone();
            let cmd = Cmd::AttachVm { jig, vm: free };
            execute_legal(&cmd, harness);
            apply_to_model(&cmd, model);
            true
        }
        Op::Detach { which } => {
            let attached = model.attached_jigs();
            if attached.is_empty() {
                return false;
            }
            let jig = attached[which % attached.len()].clone();
            let cmd = Cmd::DetachVm { jig };
            execute_legal(&cmd, harness);
            apply_to_model(&cmd, model);
            true
        }
        Op::Fork { src, slot } => {
            let existing: Vec<_> = model.jigs.iter().cloned().collect();
            if existing.is_empty() {
                return false;
            }
            let Some(new_name) = (0..NUM_JIG_SLOTS)
                .map(|i| jig_name(slot + i))
                .find(|n| !model.jig_exists(n))
            else {
                return false;
            };
            let source = existing[src % existing.len()].clone();
            let cmd = Cmd::Fork { source, new_name };
            execute_legal(&cmd, harness);
            apply_to_model(&cmd, model);
            true
        }
        Op::Doctor => {
            execute_legal(&Cmd::Doctor, harness);
            true
        }

        // ---- Illegal-intent ops: assert rejection, model unchanged ----
        Op::IllegalAttachBusyVm => {
            // Need a VM attached to jig A, plus a different detached jig B.
            let attached = model.attached_jigs();
            let detached = model.detached_jigs();
            if attached.is_empty() || detached.is_empty() {
                return false;
            }
            let busy_jig = &attached[0];
            let busy_vm = model.vm_attached_to(busy_jig).unwrap().clone();
            let target = detached[0].clone();
            let result = commands::attach::run_with_vm_manager(
                &harness.config,
                &target,
                &busy_vm,
                &harness.vm_mgr,
                &format,
            );
            assert_rejected(
                result,
                ExpectedErr::VmAlreadyAttached,
                &format!("attach busy vm {busy_vm} to {target}"),
            );
            true
        }
        Op::IllegalAttachBusyJig => {
            // Need a jig with a VM, plus a free VM to attach as a second.
            let attached = model.attached_jigs();
            if attached.is_empty() {
                return false;
            }
            let Some(free) = free_vm(model) else {
                return false;
            };
            let jig = attached[0].clone();
            let result = commands::attach::run_with_vm_manager(
                &harness.config,
                &jig,
                &free,
                &harness.vm_mgr,
                &format,
            );
            assert_rejected(
                result,
                ExpectedErr::JigAlreadyHasVm,
                &format!("attach second vm {free} to {jig}"),
            );
            true
        }
        Op::IllegalDestroyAttached => {
            let attached = model.attached_jigs();
            if attached.is_empty() {
                return false;
            }
            let jig = attached[0].clone();
            let result = commands::destroy::run(&harness.config, &jig, true, &format);
            assert_rejected(
                result,
                ExpectedErr::VmAttached,
                &format!("destroy attached jig {jig}"),
            );
            true
        }
        Op::IllegalDoubleCreate => {
            let existing: Vec<_> = model.jigs.iter().cloned().collect();
            if existing.is_empty() {
                return false;
            }
            let name = existing[0].clone();
            let result = commands::create::run(
                &harness.config,
                &name,
                None,
                &[harness.repo_spec()],
                None,
                &format,
            );
            assert_rejected(
                result,
                ExpectedErr::JigExists,
                &format!("double-create {name}"),
            );
            true
        }
        Op::IllegalForkExisting => {
            let existing: Vec<_> = model.jigs.iter().cloned().collect();
            if existing.len() < 2 {
                return false;
            }
            let source = existing[0].clone();
            let target = existing[1].clone();
            let result =
                commands::fork::run(&harness.config, &source, &target, None, &format);
            assert_rejected(
                result,
                ExpectedErr::JigExists,
                &format!("fork {source} onto existing {target}"),
            );
            true
        }
        Op::IllegalDestroyMissing { slot } => {
            let Some(name) = missing_jig(model, *slot) else {
                return false;
            };
            let result = commands::destroy::run(&harness.config, &name, true, &format);
            assert_rejected(
                result,
                ExpectedErr::JigNotFound,
                &format!("destroy missing {name}"),
            );
            true
        }
        Op::IllegalAttachMissing { slot, vm } => {
            let Some(name) = missing_jig(model, *slot) else {
                return false;
            };
            let vm = vm_name(*vm);
            let result = commands::attach::run_with_vm_manager(
                &harness.config,
                &name,
                &vm,
                &harness.vm_mgr,
                &format,
            );
            assert_rejected(
                result,
                ExpectedErr::JigNotFound,
                &format!("attach to missing {name}"),
            );
            true
        }
        Op::IllegalDetachMissing { slot } => {
            let Some(name) = missing_jig(model, *slot) else {
                return false;
            };
            let result = commands::detach::run_with_vm_manager(
                &harness.config,
                &name,
                None,
                &harness.vm_mgr,
                &format,
            );
            assert_rejected(
                result,
                ExpectedErr::JigNotFound,
                &format!("detach missing {name}"),
            );
            true
        }
        Op::IllegalDetachNoVm => {
            let detached = model.detached_jigs();
            if detached.is_empty() {
                return false;
            }
            let jig = detached[0].clone();
            let result = commands::detach::run_with_vm_manager(
                &harness.config,
                &jig,
                None,
                &harness.vm_mgr,
                &format,
            );
            assert_rejected(
                result,
                ExpectedErr::NoVmAttached,
                &format!("detach jig with no vm {jig}"),
            );
            true
        }
    }
}

// ============================================================================
// proptest runner — failing sequences shrink to a minimal counterexample
// ============================================================================

proptest! {
    // Lifecycle steps shell out to git (fixture repo per case), so each case is
    // comparatively slow. Keep the case count modest so `nix build` stays fast
    // while still exploring many interleavings of legal and illegal moves.
    #![proptest_config(ProptestConfig {
        cases: 48,
        max_shrink_iters: 256,
        ..ProptestConfig::default()
    })]

    /// Drive the system through a generated sequence of legal and illegal ops,
    /// asserting invariants (disk matches model) after every step.
    #[test]
    fn lifecycle_state_machine(ops in prop::collection::vec(op_strategy(), 1..24)) {
        let harness = TestHarness::new();
        let mut model = Model::new();

        for (step, op) in ops.iter().enumerate() {
            let did_something = interpret(op, &mut model, &harness);
            // Invariants must hold whether the op was legal-applied, illegal-rejected,
            // or skipped — an illegal move must not change on-disk state, and the
            // model is unchanged for skips.
            let _ = did_something;
            check_invariants(&model, &harness, step, &format!("{op:?}"));
        }
    }
}

// ============================================================================
// Standalone property-style tests (kept from the original suite)
// ============================================================================

/// The "master property" (Hughes): create-then-destroy leaves no trace.
#[test]
fn create_destroy_leaves_no_trace() {
    let harness = TestHarness::new();
    let repo_spec = harness.repo_spec();
    let format = OutputFormat::Human;

    // Create
    commands::create::run(&harness.config, "ephemeral", None, &[repo_spec], None, &format)
        .unwrap();

    // Verify exists
    assert!(JigPaths::new(&harness.config.root, "ephemeral")
        .meta_file
        .exists());

    // Destroy
    commands::destroy::run(&harness.config, "ephemeral", true, &format).unwrap();

    // Verify no trace
    let root = &harness.config.root;
    assert!(!root.join("data/ephemeral").exists());
    assert!(!root.join("meta/ephemeral.toml").exists());

    // Doctor should be clean
    commands::doctor::run(&harness.config, false, &format).unwrap();
}

/// Attach-then-detach returns jig to original state.
#[test]
fn attach_detach_roundtrip() {
    let harness = TestHarness::new();
    let repo_spec = harness.repo_spec();
    let format = OutputFormat::Human;

    commands::create::run(&harness.config, "roundtrip", None, &[repo_spec], None, &format)
        .unwrap();

    // Verify jig exists before attach
    let _pre_meta = commands::helpers::read_meta(&harness.config.root, "roundtrip").unwrap();

    // Attach
    commands::attach::run_with_vm_manager(
        &harness.config,
        "roundtrip",
        "vm-test",
        &harness.vm_mgr,
        &format,
    )
    .unwrap();

    // Verify attached
    let link = harness.config.mount_dir.join("vm-test");
    assert!(link.is_symlink());

    // Detach
    commands::detach::run_with_vm_manager(
        &harness.config,
        "roundtrip",
        None,
        &harness.vm_mgr,
        &format,
    )
    .unwrap();

    // Verify detached
    assert!(!link.exists());

    // No stale intents
    let stale = intent::check_stale_intents(&harness.config.root).unwrap();
    assert!(stale.is_empty());
}

/// Fork creates an independent jig: mutating one doesn't affect the other.
#[test]
fn fork_independence() {
    let harness = TestHarness::new();
    let repo_spec = harness.repo_spec();
    let format = OutputFormat::Human;

    commands::create::run(
        &harness.config,
        "parent",
        Some("the parent"),
        &[repo_spec],
        None,
        &format,
    )
    .unwrap();

    commands::fork::run(&harness.config, "parent", "child", Some("the child"), &format).unwrap();

    // Destroy parent
    commands::destroy::run(&harness.config, "parent", true, &format).unwrap();

    // Child still exists and is healthy
    let child_meta = commands::helpers::read_meta(&harness.config.root, "child").unwrap();
    assert_eq!(child_meta.jig.name, "child");
    assert_eq!(child_meta.jig.description.as_deref(), Some("the child"));
    assert_eq!(child_meta.jig.state, crate::types::JigState::Active);

    // Directory structure is intact
    let paths = JigPaths::new(&harness.config.root, "child");
    assert!(paths.data_dir.is_dir());
    assert!(paths.repos_writable.is_dir());
}

/// Doctor detects and repairs orphaned state.
#[test]
fn doctor_detects_all_corruption_types() {
    let harness = TestHarness::new();
    let root = &harness.config.root;
    let format = OutputFormat::Human;

    // Create orphaned data
    std::fs::create_dir_all(root.join("data/orphan-data")).unwrap();

    // Create orphaned meta
    let orphan_meta = crate::types::JigMeta {
        schema: crate::types::CURRENT_SCHEMA,
        jig: crate::types::JigInfo {
            name: "orphan-meta".to_string(),
            description: None,
            state: crate::types::JigState::Active,
            created: chrono::Utc::now(),
            last_active: None,
            last_merged: None,
        },
        repos: vec![],
    };
    let content = toml::to_string(&orphan_meta).unwrap();
    std::fs::write(root.join("meta/orphan-meta.toml"), &content).unwrap();

    // Create broken symlink
    std::os::unix::fs::symlink(
        root.join("data/nonexistent"),
        harness.config.mount_dir.join("broken-vm"),
    )
    .unwrap();

    // Create stale intent
    let intent = intent::IntentLog {
        operation: intent::Operation::Create {
            jig: "stale".to_string(),
        },
        started: chrono::Utc::now(),
        pid: 999999999,
    };
    intent::write_intent(root, &intent).unwrap();

    // Doctor --fix should clean up everything
    commands::doctor::run(&harness.config, true, &format).unwrap();

    // Verify all cleaned up
    assert!(!root.join("data/orphan-data").exists());
    assert!(!root.join("meta/orphan-meta.toml").exists());
    assert!(!harness.config.mount_dir.join("broken-vm").exists());
    let stale = intent::check_stale_intents(root).unwrap();
    assert!(stale.is_empty());
}
