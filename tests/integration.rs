use assert_cmd::Command;
use predicates::prelude::*;
use std::path::Path;
use tempfile::TempDir;

fn bench_cmd(root: &Path, mount_dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("bench").unwrap();
    cmd.arg("--root")
        .arg(root)
        .arg("--mount-dir")
        .arg(mount_dir);
    cmd
}

/// Create a minimal git repo that can be used as a --repo source.
fn create_fixture_repo(dir: &Path) -> std::path::PathBuf {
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

#[test]
fn test_list_empty() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("No benches found"));
}

#[test]
fn test_list_json_empty() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .arg("--format")
        .arg("json")
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"benches\""));
}

#[test]
fn test_destroy_nonexistent() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .args(["destroy", "no-such-bench"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

#[test]
fn test_status_nonexistent() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .args(["status", "no-such-bench"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

#[test]
fn test_doctor_clean() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("All clear"));
}

#[test]
fn test_doctor_json() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .arg("--format")
        .arg("json")
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"issue_count\": 0"));
}

#[test]
fn test_completions() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .args(["completions", "bash"])
        .assert()
        .success();
}

#[test]
fn test_list_state_filter_invalid() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .args(["list", "--state", "bogus"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Unknown state"));
}

#[test]
fn test_create_no_repos() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .args(["create", "mybench"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created bench \"mybench\""));

    // Verify it shows up in list
    bench_cmd(root.path(), mount.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("mybench"));
}

#[test]
fn test_create_no_repos_metadata() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .args(["create", "empty-repos"])
        .assert()
        .success();

    // Verify metadata has empty repos array
    let meta_content =
        std::fs::read_to_string(root.path().join("meta/empty-repos.toml")).unwrap();
    assert!(
        !meta_content.contains("[[repos]]"),
        "metadata should have no repos entries"
    );

    // Verify bench status works
    bench_cmd(root.path(), mount.path())
        .args(["status", "empty-repos"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Bench: empty-repos"));
}

#[test]
fn test_create_invalid_repo_spec() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .args(["create", "mybench", "--repo", "bad-spec"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Invalid repo spec"));
}

#[test]
fn test_doctor_detects_orphaned_data() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    // Create data dir without metadata
    let data_dir = root.path().join("data").join("orphan");
    std::fs::create_dir_all(&data_dir).unwrap();
    std::fs::create_dir_all(root.path().join("meta")).unwrap();

    bench_cmd(root.path(), mount.path())
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("Orphaned data directory"));
}

#[test]
fn test_shelve_nonexistent() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .args(["shelve", "no-such-bench"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

// ============================================================================
// Happy-path integration tests
// ============================================================================

#[test]
fn test_create_and_list() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    // Create a bench
    bench_cmd(root.path(), mount.path())
        .args(["create", "my-bench", "--repo", &repo_spec])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created bench \"my-bench\""));

    // Verify meta and data exist
    assert!(root.path().join("meta/my-bench.toml").exists());
    assert!(root.path().join("data/my-bench").is_dir());
    assert!(root
        .path()
        .join("data/my-bench/repos/writable/fixture-repo")
        .is_dir());

    // List should show it
    bench_cmd(root.path(), mount.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("my-bench"))
        .stdout(predicate::str::contains("active"));
}

#[test]
fn test_create_and_status() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    bench_cmd(root.path(), mount.path())
        .args([
            "create",
            "status-bench",
            "--description",
            "A test bench",
            "--repo",
            &repo_spec,
        ])
        .assert()
        .success();

    // Status should show details
    bench_cmd(root.path(), mount.path())
        .args(["status", "status-bench"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Bench: status-bench"))
        .stdout(predicate::str::contains("A test bench"))
        .stdout(predicate::str::contains("active"))
        .stdout(predicate::str::contains("fixture-repo"));
}

#[test]
fn test_create_list_json() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    bench_cmd(root.path(), mount.path())
        .args(["create", "json-bench", "--repo", &repo_spec])
        .assert()
        .success();

    // Parse JSON output structurally (MacIver's advice: don't string-match JSON)
    let output = bench_cmd(root.path(), mount.path())
        .args(["--format", "json", "list"])
        .output()
        .unwrap();

    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let benches = json["benches"].as_array().unwrap();
    assert_eq!(benches.len(), 1);
    assert_eq!(benches[0]["name"], "json-bench");
    assert_eq!(benches[0]["state"], "active");
}

#[test]
fn test_create_and_destroy() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    bench_cmd(root.path(), mount.path())
        .args(["create", "doomed", "--repo", &repo_spec])
        .assert()
        .success();

    // Destroy it
    bench_cmd(root.path(), mount.path())
        .args(["destroy", "doomed", "--force"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Destroyed bench \"doomed\""));

    // Verify fully removed
    assert!(!root.path().join("meta/doomed.toml").exists());
    assert!(!root.path().join("data/doomed").exists());

    // List should be empty
    bench_cmd(root.path(), mount.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("No benches found"));

    // Doctor should report clean
    bench_cmd(root.path(), mount.path())
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("All clear"));
}

#[test]
fn test_create_and_shelve() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    bench_cmd(root.path(), mount.path())
        .args(["create", "shelf-bench", "--repo", &repo_spec])
        .assert()
        .success();

    // Add ephemeral data to verify it gets cleared
    let ephemeral_dir = root.path().join("data/shelf-bench/ephemeral");
    std::fs::write(ephemeral_dir.join("temp-file.txt"), "ephemeral data").unwrap();

    // Shelve
    bench_cmd(root.path(), mount.path())
        .args(["shelve", "shelf-bench"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Shelved bench \"shelf-bench\""));

    // Verify state is shelved (via JSON)
    let output = bench_cmd(root.path(), mount.path())
        .args(["--format", "json", "list"])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["benches"][0]["state"], "shelved");

    // Verify ephemeral data cleared
    let ephemeral_entries: Vec<_> = std::fs::read_dir(&ephemeral_dir)
        .unwrap()
        .collect();
    assert!(ephemeral_entries.is_empty());

    // Shelving again should error
    bench_cmd(root.path(), mount.path())
        .args(["shelve", "shelf-bench"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("already shelved"));
}

#[test]
fn test_create_and_fork() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    bench_cmd(root.path(), mount.path())
        .args(["create", "original", "--repo", &repo_spec])
        .assert()
        .success();

    // Fork
    bench_cmd(root.path(), mount.path())
        .args(["fork", "original", "the-fork"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Forked"));

    // Both should exist
    assert!(root.path().join("meta/original.toml").exists());
    assert!(root.path().join("meta/the-fork.toml").exists());
    assert!(root.path().join("data/original").is_dir());
    assert!(root.path().join("data/the-fork").is_dir());

    // Fork is independent: destroy original, fork survives
    bench_cmd(root.path(), mount.path())
        .args(["destroy", "original", "--force"])
        .assert()
        .success();

    bench_cmd(root.path(), mount.path())
        .args(["status", "the-fork"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Bench: the-fork"));
}

#[test]
fn test_create_duplicate_name_errors() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    bench_cmd(root.path(), mount.path())
        .args(["create", "dup-bench", "--repo", &repo_spec])
        .assert()
        .success();

    // Creating with same name should fail
    bench_cmd(root.path(), mount.path())
        .args(["create", "dup-bench", "--repo", &repo_spec])
        .assert()
        .failure()
        .stderr(predicate::str::contains("already exists"));
}

#[test]
fn test_list_state_filter() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    // Create two benches
    bench_cmd(root.path(), mount.path())
        .args(["create", "active-bench", "--repo", &repo_spec])
        .assert()
        .success();
    bench_cmd(root.path(), mount.path())
        .args(["create", "shelved-bench", "--repo", &repo_spec])
        .assert()
        .success();

    // Shelve one
    bench_cmd(root.path(), mount.path())
        .args(["shelve", "shelved-bench"])
        .assert()
        .success();

    // Filter by state=active
    bench_cmd(root.path(), mount.path())
        .args(["list", "--state", "active"])
        .assert()
        .success()
        .stdout(predicate::str::contains("active-bench"))
        .stdout(predicate::str::contains("shelved-bench").not());

    // Filter by state=shelved
    bench_cmd(root.path(), mount.path())
        .args(["list", "--state", "shelved"])
        .assert()
        .success()
        .stdout(predicate::str::contains("shelved-bench"))
        .stdout(predicate::str::contains("active-bench").not());
}

#[test]
fn test_doctor_fix_orphaned_data() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    // Create orphaned data dir
    std::fs::create_dir_all(root.path().join("data/orphan")).unwrap();
    std::fs::create_dir_all(root.path().join("meta")).unwrap();

    // Doctor without --fix should report but not remove
    bench_cmd(root.path(), mount.path())
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("Orphaned data directory"));

    assert!(root.path().join("data/orphan").exists());

    // Doctor --fix should move to .trash
    bench_cmd(root.path(), mount.path())
        .args(["doctor", "--fix"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Moved orphaned data directory"));

    assert!(!root.path().join("data/orphan").exists());
    assert!(root.path().join(".trash/orphan").exists());
}

#[test]
fn test_doctor_fix_orphaned_meta() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    // Create orphaned meta file (valid TOML that parses as BenchMeta)
    std::fs::create_dir_all(root.path().join("meta")).unwrap();
    std::fs::create_dir_all(root.path().join("data")).unwrap();
    std::fs::write(
        root.path().join("meta/orphan.toml"),
        r#"schema = 1

[bench]
name = "orphan"
state = "active"
created = "2024-01-01T00:00:00Z"

[[repos]]
name = "r"
source = "/tmp/r"
writable = true
"#,
    )
    .unwrap();

    // Doctor --fix should remove orphaned meta
    bench_cmd(root.path(), mount.path())
        .args(["doctor", "--fix"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Removed orphaned metadata"));

    assert!(!root.path().join("meta/orphan.toml").exists());
}

#[test]
fn test_full_lifecycle_create_shelve_destroy() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    // Create
    bench_cmd(root.path(), mount.path())
        .args(["create", "lifecycle", "--repo", &repo_spec])
        .assert()
        .success();

    // Shelve
    bench_cmd(root.path(), mount.path())
        .args(["shelve", "lifecycle"])
        .assert()
        .success();

    // Destroy (shelved benches can be destroyed)
    bench_cmd(root.path(), mount.path())
        .args(["destroy", "lifecycle", "--force"])
        .assert()
        .success();

    // Clean state
    bench_cmd(root.path(), mount.path())
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("All clear"));
}
