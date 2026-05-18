//! Stateful lifecycle tests — Hughes' state machine approach.
//!
//! Generates random sequences of bench lifecycle commands and verifies that
//! invariants hold after every command. Uses proptest for generation.

use crate::cli::OutputFormat;
use crate::commands;
use crate::config::Config;
use crate::exec::test_support::TestVmManager;
use crate::intent;
use crate::types::{BenchPaths, BenchState};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use tempfile::TempDir;

// ============================================================================
// Model — abstract representation of expected state
// ============================================================================

#[derive(Debug, Clone)]
struct Model {
    /// Known benches and their expected states.
    benches: HashMap<String, BenchState>,
    /// VM → bench attachments.
    vm_to_bench: HashMap<String, String>,
}

impl Model {
    fn new() -> Self {
        Model {
            benches: HashMap::new(),
            vm_to_bench: HashMap::new(),
        }
    }

    fn bench_exists(&self, name: &str) -> bool {
        self.benches.contains_key(name)
    }

    fn vm_attached_to(&self, bench: &str) -> Option<&String> {
        self.vm_to_bench
            .iter()
            .find(|(_, b)| b.as_str() == bench)
            .map(|(vm, _)| vm)
    }

    fn vm_is_free(&self, vm: &str) -> bool {
        !self.vm_to_bench.contains_key(vm)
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
    /// Fixture git repo for creating benches.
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
}

fn create_fixture_repo(dir: &std::path::Path) -> PathBuf {
    let repo = dir.join("fixture-repo");
    std::fs::create_dir_all(&repo).unwrap();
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
// Commands — operations that mutate state
// ============================================================================

#[derive(Debug, Clone)]
enum Cmd {
    Create { name: String },
    Destroy { name: String },
    Shelve { name: String },
    AttachVm { bench: String, vm: String },
    DetachVm { bench: String },
    Fork { source: String, new_name: String },
    Doctor,
}

/// Generate a command sequence that respects preconditions.
fn generate_commands(model: &mut Model, _harness: &TestHarness, rng: &mut impl Rng) -> Vec<Cmd> {
    let mut cmds = Vec::new();
    let num_steps = rng.random_range(5..20);

    let bench_names: Vec<String> = (0..6).map(|i| format!("bench-{i}")).collect();
    let vm_names: Vec<String> = (0..3).map(|i| format!("vm-{i}")).collect();

    for _ in 0..num_steps {
        // Weight toward commands that have valid preconditions
        let existing: Vec<_> = model.benches.keys().cloned().collect();
        let active: Vec<_> = model
            .benches
            .iter()
            .filter(|(_, s)| **s == BenchState::Active)
            .map(|(n, _)| n.clone())
            .collect();
        let detached_active: Vec<_> = active
            .iter()
            .filter(|n| model.vm_attached_to(n).is_none())
            .cloned()
            .collect();
        let non_existing: Vec<_> = bench_names
            .iter()
            .filter(|n| !model.bench_exists(n))
            .cloned()
            .collect();
        let free_vms: Vec<_> = vm_names
            .iter()
            .filter(|v| model.vm_is_free(v))
            .cloned()
            .collect();
        let attached: Vec<_> = model
            .benches
            .keys()
            .filter(|n| model.vm_attached_to(n).is_some())
            .cloned()
            .collect();

        // Build possible commands with weights
        let mut options: Vec<(Cmd, u32)> = Vec::new();

        if !non_existing.is_empty() {
            let name = non_existing[rng.random_range(0..non_existing.len())].clone();
            options.push((Cmd::Create { name }, 3));
        }

        if !detached_active.is_empty() {
            let name = detached_active[rng.random_range(0..detached_active.len())].clone();
            options.push((Cmd::Destroy { name: name.clone() }, 1));
            options.push((Cmd::Shelve { name }, 2));
        }

        if !detached_active.is_empty() && !free_vms.is_empty() {
            let bench = detached_active[rng.random_range(0..detached_active.len())].clone();
            let vm = free_vms[rng.random_range(0..free_vms.len())].clone();
            options.push((Cmd::AttachVm { bench, vm }, 3));
        }

        if !attached.is_empty() {
            let bench = attached[rng.random_range(0..attached.len())].clone();
            options.push((Cmd::DetachVm { bench }, 2));
        }

        if !existing.is_empty() && !non_existing.is_empty() {
            let source = existing[rng.random_range(0..existing.len())].clone();
            let new_name = non_existing[rng.random_range(0..non_existing.len())].clone();
            options.push((Cmd::Fork { source, new_name }, 2));
        }

        options.push((Cmd::Doctor, 1));

        if options.is_empty() {
            continue;
        }

        // Weighted selection
        let total: u32 = options.iter().map(|(_, w)| *w).sum();
        let mut pick = rng.random_range(0..total);
        let mut chosen = None;
        for (cmd, w) in &options {
            if pick < *w {
                chosen = Some(cmd.clone());
                break;
            }
            pick -= w;
        }
        let cmd = chosen.unwrap_or_else(|| options.last().unwrap().0.clone());

        // Apply to model
        match &cmd {
            Cmd::Create { name } => {
                model.benches.insert(name.clone(), BenchState::Active);
            }
            Cmd::Destroy { name } => {
                model.benches.remove(name);
            }
            Cmd::Shelve { name } => {
                model.benches.insert(name.clone(), BenchState::Shelved);
            }
            Cmd::AttachVm { bench, vm } => {
                model.vm_to_bench.insert(vm.clone(), bench.clone());
                // Attach auto-activates shelved benches
                model.benches.insert(bench.clone(), BenchState::Active);
            }
            Cmd::DetachVm { bench } => {
                let vm = model
                    .vm_attached_to(bench)
                    .cloned()
                    .expect("detach requires attachment");
                model.vm_to_bench.remove(&vm);
            }
            Cmd::Fork { source, new_name } => {
                let _state = model.benches.get(source).copied().unwrap();
                // Fork always creates an Active bench
                model.benches.insert(new_name.clone(), BenchState::Active);
            }
            Cmd::Doctor => {}
        }

        cmds.push(cmd);
    }

    cmds
}

/// Execute a command against the real system.
fn execute_cmd(cmd: &Cmd, harness: &TestHarness) {
    let format = OutputFormat::Human;
    match cmd {
        Cmd::Create { name } => {
            let repo_spec = format!("{}:rw", harness.fixture_repo.display());
            commands::create::run(
                &harness.config,
                name,
                None,
                &[repo_spec],
                None,
                &format,
            )
            .unwrap_or_else(|e| panic!("create {name} failed: {e}"));
        }
        Cmd::Destroy { name } => {
            commands::destroy::run(&harness.config, name, true, &format)
                .unwrap_or_else(|e| panic!("destroy {name} failed: {e}"));
        }
        Cmd::Shelve { name } => {
            commands::shelve::run(&harness.config, name, &format)
                .unwrap_or_else(|e| panic!("shelve {name} failed: {e}"));
        }
        Cmd::AttachVm { bench, vm } => {
            commands::attach::run_with_vm_manager(
                &harness.config,
                bench,
                vm,
                &harness.vm_mgr,
                &format,
            )
            .unwrap_or_else(|e| panic!("attach {bench} {vm} failed: {e}"));
        }
        Cmd::DetachVm { bench } => {
            commands::detach::run_with_vm_manager(
                &harness.config,
                bench,
                None,
                &harness.vm_mgr,
                &format,
            )
            .unwrap_or_else(|e| panic!("detach {bench} failed: {e}"));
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

// ============================================================================
// Invariant checks — run after every command (Hughes' approach)
// ============================================================================

fn check_invariants(model: &Model, harness: &TestHarness, step: usize, cmd: &Cmd) {
    let root = &harness.config.root;
    let mount = &harness.config.mount_dir;

    // Invariant 1: metadata ↔ data consistency
    // Every bench in the model has both a meta file and a data dir.
    for (name, expected_state) in &model.benches {
        let paths = BenchPaths::new(root, name);
        assert!(
            paths.meta_file.exists(),
            "step {step} ({cmd:?}): meta file missing for bench {name}"
        );
        assert!(
            paths.data_dir.is_dir(),
            "step {step} ({cmd:?}): data dir missing for bench {name}"
        );

        // Check state matches
        let meta = commands::helpers::read_meta(root, name)
            .unwrap_or_else(|e| panic!("step {step}: read_meta({name}) failed: {e}"));
        assert_eq!(
            meta.bench.state, *expected_state,
            "step {step} ({cmd:?}): state mismatch for bench {name}: expected {expected_state:?}, got {:?}",
            meta.bench.state
        );
    }

    // Invariant 2: no orphaned meta or data
    // Every meta file on disk corresponds to a bench in the model.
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
                        model.bench_exists(stem),
                        "step {step} ({cmd:?}): orphaned meta file for {stem}"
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
                    model.bench_exists(&name),
                    "step {step} ({cmd:?}): orphaned data dir for {name}"
                );
            }
        }
    }

    // Invariant 3: symlink validity
    // Every VM→bench attachment in the model corresponds to a valid symlink.
    for (vm, bench) in &model.vm_to_bench {
        let link = mount.join(vm);
        assert!(
            link.is_symlink(),
            "step {step} ({cmd:?}): expected symlink for VM {vm} -> bench {bench}"
        );
        let target = std::fs::read_link(&link).unwrap();
        let expected = BenchPaths::new(root, bench).data_dir;
        assert_eq!(
            target, expected,
            "step {step} ({cmd:?}): symlink target mismatch for VM {vm}"
        );
    }

    // No symlinks exist for VMs not in the model
    if mount.exists() {
        let expected_vms: HashSet<_> = model.vm_to_bench.keys().cloned().collect();
        for entry in std::fs::read_dir(mount).unwrap().flatten() {
            let path = entry.path();
            if path.is_symlink() {
                let name = entry.file_name().to_string_lossy().to_string();
                assert!(
                    expected_vms.contains(&name),
                    "step {step} ({cmd:?}): unexpected symlink for VM {name}"
                );
            }
        }
    }

    // Invariant 4: shelved-implies-detached
    for (name, state) in &model.benches {
        if *state == BenchState::Shelved {
            assert!(
                model.vm_attached_to(name).is_none(),
                "step {step} ({cmd:?}): shelved bench {name} has VM attached"
            );
        }
    }

    // Invariant 5: directory structure completeness
    for name in model.benches.keys() {
        let paths = BenchPaths::new(root, name);
        assert!(paths.repos_writable.is_dir(), "step {step}: missing repos/writable for {name}");
        assert!(paths.repos_readonly.is_dir(), "step {step}: missing repos/readonly for {name}");
        assert!(paths.artifacts.is_dir(), "step {step}: missing artifacts for {name}");
        assert!(paths.workspaces.is_dir(), "step {step}: missing workspaces for {name}");
        assert!(paths.ephemeral.is_dir(), "step {step}: missing ephemeral for {name}");
    }

    // Invariant 6: no stale intent logs
    let stale = intent::check_stale_intents(root).unwrap();
    assert!(
        stale.is_empty(),
        "step {step} ({cmd:?}): stale intent logs found: {stale:?}"
    );
}

// ============================================================================
// Test runner — uses simple RNG seeding for reproducibility
// ============================================================================

use rand::Rng;
use rand::RngExt;
use rand::SeedableRng;

#[test]
fn lifecycle_state_machine_deterministic() {
    // Run multiple seeds to explore different command sequences
    for seed in 0..20u64 {
        let mut rng = rand::rngs::StdRng::seed_from_u64(seed);
        let harness = TestHarness::new();
        let mut model = Model::new();

        let cmds = generate_commands(&mut model, &harness, &mut rng);

        // Reset model — we'll rebuild it as we execute
        let mut model = Model::new();

        for (step, cmd) in cmds.iter().enumerate() {
            execute_cmd(cmd, &harness);

            // Update model after execution
            match cmd {
                Cmd::Create { name } => {
                    model.benches.insert(name.clone(), BenchState::Active);
                }
                Cmd::Destroy { name } => {
                    model.benches.remove(name);
                }
                Cmd::Shelve { name } => {
                    model.benches.insert(name.clone(), BenchState::Shelved);
                }
                Cmd::AttachVm { bench, vm } => {
                    model.vm_to_bench.insert(vm.clone(), bench.clone());
                    model.benches.insert(bench.clone(), BenchState::Active);
                }
                Cmd::DetachVm { bench } => {
                    let vm = model
                        .vm_to_bench
                        .iter()
                        .find(|(_, b)| b.as_str() == bench)
                        .map(|(v, _)| v.clone())
                        .unwrap();
                    model.vm_to_bench.remove(&vm);
                }
                Cmd::Fork { source: _, new_name } => {
                    model.benches.insert(new_name.clone(), BenchState::Active);
                }
                Cmd::Doctor => {}
            }

            check_invariants(&model, &harness, step, cmd);
        }
    }
}

/// The "master property" (Hughes): create-then-destroy leaves no trace.
#[test]
fn create_destroy_leaves_no_trace() {
    let harness = TestHarness::new();
    let repo_spec = format!("{}:rw", harness.fixture_repo.display());
    let format = OutputFormat::Human;

    // Create
    commands::create::run(
        &harness.config,
        "ephemeral",
        None,
        &[repo_spec],
        None,
        &format,
    )
    .unwrap();

    // Verify exists
    assert!(BenchPaths::new(&harness.config.root, "ephemeral")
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

/// Attach-then-detach returns bench to original state.
#[test]
fn attach_detach_roundtrip() {
    let harness = TestHarness::new();
    let repo_spec = format!("{}:rw", harness.fixture_repo.display());
    let format = OutputFormat::Human;

    commands::create::run(
        &harness.config,
        "roundtrip",
        None,
        &[repo_spec],
        None,
        &format,
    )
    .unwrap();

    // Record pre-attach state
    let pre_meta = commands::helpers::read_meta(&harness.config.root, "roundtrip").unwrap();
    assert_eq!(pre_meta.bench.state, BenchState::Active);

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

    // State should still be active
    let post_meta = commands::helpers::read_meta(&harness.config.root, "roundtrip").unwrap();
    assert_eq!(post_meta.bench.state, BenchState::Active);

    // No stale intents
    let stale = intent::check_stale_intents(&harness.config.root).unwrap();
    assert!(stale.is_empty());
}

/// Fork creates an independent bench: mutating one doesn't affect the other.
#[test]
fn fork_independence() {
    let harness = TestHarness::new();
    let repo_spec = format!("{}:rw", harness.fixture_repo.display());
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

    commands::fork::run(
        &harness.config,
        "parent",
        "child",
        Some("the child"),
        &format,
    )
    .unwrap();

    // Destroy parent
    commands::destroy::run(&harness.config, "parent", true, &format).unwrap();

    // Child still exists and is healthy
    let child_meta = commands::helpers::read_meta(&harness.config.root, "child").unwrap();
    assert_eq!(child_meta.bench.name, "child");
    assert_eq!(
        child_meta.bench.description.as_deref(),
        Some("the child")
    );
    assert_eq!(child_meta.bench.state, BenchState::Active);

    // Directory structure is intact
    let paths = BenchPaths::new(&harness.config.root, "child");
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
    let orphan_meta = crate::types::BenchMeta {
        schema: crate::types::CURRENT_SCHEMA,
        bench: crate::types::BenchInfo {
            name: "orphan-meta".to_string(),
            description: None,
            state: BenchState::Active,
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
            bench: "stale".to_string(),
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
