use assert_cmd::Command;
use predicates::prelude::*;
use std::path::Path;
use tempfile::TempDir;

fn jig_cmd(root: &Path, mount_dir: &Path) -> Command {
    let mut cmd = Command::cargo_bin("jig").unwrap();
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

    jig_cmd(root.path(), mount.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("No jigs found"));
}

#[test]
fn test_list_json_empty() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .arg("--format")
        .arg("json")
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("\"jigs\""));
}

#[test]
fn test_destroy_nonexistent() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["destroy", "no-such-jig"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

#[test]
fn test_status_nonexistent() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["status", "no-such-jig"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

#[test]
fn test_doctor_clean() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("All clear"));
}

#[test]
fn test_doctor_json() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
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

    jig_cmd(root.path(), mount.path())
        .args(["completions", "bash"])
        .assert()
        .success();
}

#[test]
fn test_list_state_filter_invalid() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["list", "--state", "bogus"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("Unknown state"));
}

#[test]
fn test_create_no_repos() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["create", "myjig"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created jig \"myjig\""));

    // Verify it shows up in list
    jig_cmd(root.path(), mount.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("myjig"));
}

#[test]
fn test_create_no_repos_metadata() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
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

    // Verify jig status works
    jig_cmd(root.path(), mount.path())
        .args(["status", "empty-repos"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Jig: empty-repos"));
}

#[test]
fn test_create_invalid_repo_spec() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["create", "myjig", "--repo", "bad-spec"])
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

    jig_cmd(root.path(), mount.path())
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("Orphaned data directory"));
}

#[test]
fn test_shelve_nonexistent() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["shelve", "no-such-jig"])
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

    // Create a jig
    jig_cmd(root.path(), mount.path())
        .args(["create", "my-jig", "--repo", &repo_spec])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created jig \"my-jig\""));

    // Verify meta and data exist
    assert!(root.path().join("meta/my-jig.toml").exists());
    assert!(root.path().join("data/my-jig").is_dir());
    assert!(root
        .path()
        .join("data/my-jig/repos/writable/fixture-repo")
        .is_dir());

    // List should show it
    jig_cmd(root.path(), mount.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("my-jig"))
        .stdout(predicate::str::contains("active"));
}

#[test]
fn test_create_and_status() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    jig_cmd(root.path(), mount.path())
        .args([
            "create",
            "status-jig",
            "--description",
            "A test jig",
            "--repo",
            &repo_spec,
        ])
        .assert()
        .success();

    // Status should show details
    jig_cmd(root.path(), mount.path())
        .args(["status", "status-jig"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Jig: status-jig"))
        .stdout(predicate::str::contains("A test jig"))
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

    jig_cmd(root.path(), mount.path())
        .args(["create", "json-jig", "--repo", &repo_spec])
        .assert()
        .success();

    // Parse JSON output structurally (MacIver's advice: don't string-match JSON)
    let output = jig_cmd(root.path(), mount.path())
        .args(["--format", "json", "list"])
        .output()
        .unwrap();

    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let jigs = json["jigs"].as_array().unwrap();
    assert_eq!(jigs.len(), 1);
    assert_eq!(jigs[0]["name"], "json-jig");
    assert_eq!(jigs[0]["state"], "active");
}

#[test]
fn test_create_and_destroy() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "doomed", "--repo", &repo_spec])
        .assert()
        .success();

    // Destroy it
    jig_cmd(root.path(), mount.path())
        .args(["destroy", "doomed", "--force"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Destroyed jig \"doomed\""));

    // Verify fully removed
    assert!(!root.path().join("meta/doomed.toml").exists());
    assert!(!root.path().join("data/doomed").exists());

    // List should be empty
    jig_cmd(root.path(), mount.path())
        .arg("list")
        .assert()
        .success()
        .stdout(predicate::str::contains("No jigs found"));

    // Doctor should report clean
    jig_cmd(root.path(), mount.path())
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

    jig_cmd(root.path(), mount.path())
        .args(["create", "shelf-jig", "--repo", &repo_spec])
        .assert()
        .success();

    // Add ephemeral data to verify it gets cleared
    let ephemeral_dir = root.path().join("data/shelf-jig/ephemeral");
    std::fs::write(ephemeral_dir.join("temp-file.txt"), "ephemeral data").unwrap();

    // Shelve
    jig_cmd(root.path(), mount.path())
        .args(["shelve", "shelf-jig"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Shelved jig \"shelf-jig\""));

    // Verify state is shelved (via JSON)
    let output = jig_cmd(root.path(), mount.path())
        .args(["--format", "json", "list"])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["jigs"][0]["state"], "shelved");

    // Verify ephemeral data cleared
    let ephemeral_entries: Vec<_> = std::fs::read_dir(&ephemeral_dir)
        .unwrap()
        .collect();
    assert!(ephemeral_entries.is_empty());

    // Shelving again should error
    jig_cmd(root.path(), mount.path())
        .args(["shelve", "shelf-jig"])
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

    jig_cmd(root.path(), mount.path())
        .args(["create", "original", "--repo", &repo_spec])
        .assert()
        .success();

    // Fork
    jig_cmd(root.path(), mount.path())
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
    jig_cmd(root.path(), mount.path())
        .args(["destroy", "original", "--force"])
        .assert()
        .success();

    jig_cmd(root.path(), mount.path())
        .args(["status", "the-fork"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Jig: the-fork"));
}

#[test]
fn test_create_duplicate_name_errors() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", repo.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "dup-jig", "--repo", &repo_spec])
        .assert()
        .success();

    // Creating with same name should fail
    jig_cmd(root.path(), mount.path())
        .args(["create", "dup-jig", "--repo", &repo_spec])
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

    // Create two jigs
    jig_cmd(root.path(), mount.path())
        .args(["create", "active-jig", "--repo", &repo_spec])
        .assert()
        .success();
    jig_cmd(root.path(), mount.path())
        .args(["create", "shelved-jig", "--repo", &repo_spec])
        .assert()
        .success();

    // Shelve one
    jig_cmd(root.path(), mount.path())
        .args(["shelve", "shelved-jig"])
        .assert()
        .success();

    // Filter by state=active
    jig_cmd(root.path(), mount.path())
        .args(["list", "--state", "active"])
        .assert()
        .success()
        .stdout(predicate::str::contains("active-jig"))
        .stdout(predicate::str::contains("shelved-jig").not());

    // Filter by state=shelved
    jig_cmd(root.path(), mount.path())
        .args(["list", "--state", "shelved"])
        .assert()
        .success()
        .stdout(predicate::str::contains("shelved-jig"))
        .stdout(predicate::str::contains("active-jig").not());
}

#[test]
fn test_doctor_fix_orphaned_data() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    // Create orphaned data dir
    std::fs::create_dir_all(root.path().join("data/orphan")).unwrap();
    std::fs::create_dir_all(root.path().join("meta")).unwrap();

    // Doctor without --fix should report but not remove
    jig_cmd(root.path(), mount.path())
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("Orphaned data directory"));

    assert!(root.path().join("data/orphan").exists());

    // Doctor --fix should move to .trash
    jig_cmd(root.path(), mount.path())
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

    // Create orphaned meta file (valid TOML that parses as JigMeta)
    std::fs::create_dir_all(root.path().join("meta")).unwrap();
    std::fs::create_dir_all(root.path().join("data")).unwrap();
    std::fs::write(
        root.path().join("meta/orphan.toml"),
        r#"schema = 1

[jig]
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
    jig_cmd(root.path(), mount.path())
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
    jig_cmd(root.path(), mount.path())
        .args(["create", "lifecycle", "--repo", &repo_spec])
        .assert()
        .success();

    // Shelve
    jig_cmd(root.path(), mount.path())
        .args(["shelve", "lifecycle"])
        .assert()
        .success();

    // Destroy (shelved jigs can be destroyed)
    jig_cmd(root.path(), mount.path())
        .args(["destroy", "lifecycle", "--force"])
        .assert()
        .success();

    // Clean state
    jig_cmd(root.path(), mount.path())
        .arg("doctor")
        .assert()
        .success()
        .stdout(predicate::str::contains("All clear"));
}
