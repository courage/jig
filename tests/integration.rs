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

/// Helper: an initialized but commitless repo — `main` is unborn, so
/// `refs/heads/main` does not resolve. Stands in for an empty source repo.
fn create_empty_fixture_repo(dir: &Path) -> std::path::PathBuf {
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
        .stdout(predicate::str::contains("my-jig"));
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

// ============================================================================
// Sync tests
// ============================================================================

/// Helper: add a new commit to a git repo and return its hash.
///
/// Uses `-c` flags to supply git identity so tests work in environments
/// without a global gitconfig (e.g. Nix build sandbox).
fn add_commit(repo: &Path, filename: &str, content: &str, message: &str) -> String {
    std::fs::write(repo.join(filename), content).unwrap();
    let add = std::process::Command::new("git")
        .args(["add", "."])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(add.status.success(), "git add failed: {}", String::from_utf8_lossy(&add.stderr));
    let commit = std::process::Command::new("git")
        .args([
            "-c", "user.email=test@test.com",
            "-c", "user.name=Test",
            "commit", "-m", message,
        ])
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(commit.status.success(), "git commit failed: {}", String::from_utf8_lossy(&commit.stderr));
    let output = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Helper: get the HEAD commit hash of a git repo.
fn head_oid(repo: &Path) -> String {
    let output = std::process::Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(repo)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Helper: resolve a branch ref to its commit hash.
fn branch_oid(repo: &Path, branch: &str) -> String {
    let output = std::process::Command::new("git")
        .args(["rev-parse", branch])
        .current_dir(repo)
        .output()
        .unwrap();
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

/// Helper: check if a commit is reachable from a branch.
fn commit_reachable(repo: &Path, commit: &str, branch: &str) -> bool {
    let result = std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", commit, branch])
        .current_dir(repo)
        .output()
        .unwrap();
    result.status.success()
}

#[test]
fn test_sync_pulls_new_commits_into_jig() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    // Create jig from source
    jig_cmd(root.path(), mount.path())
        .args(["create", "sync-test", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/sync-test/repos/writable/fixture-repo");

    // Record jig branch before sync
    let before_oid = branch_oid(&jig_repo, "main");

    // Add a new commit to the source repo (upstream advances)
    let new_oid = add_commit(&source, "new-file.txt", "hello sync\n", "upstream advance");
    assert_ne!(before_oid, new_oid);

    // Sync should succeed and report the updated branch
    jig_cmd(root.path(), mount.path())
        .args(["sync", "sync-test"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Synced"))
        .stdout(predicate::str::contains("updated"));

    // The jig's main branch should now point to the same commit as source.
    // (Sync updates the branch ref but not the working tree — the agent
    // uses jj, which manages working copies independently.)
    let after_oid = branch_oid(&jig_repo, "main");
    assert_eq!(
        after_oid, new_oid,
        "jig copy's main branch should match source after sync"
    );

    // The new commit should be reachable from main
    assert!(
        commit_reachable(&jig_repo, &new_oid, "main"),
        "synced commit should be reachable from main"
    );
}

#[test]
fn test_sync_nonexistent_jig() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["sync", "no-such-jig"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

#[test]
fn test_sync_jig_with_no_repos_is_noop() {
    // Sync converges over the whole repo set; an empty set is a trivial,
    // successful no-op rather than an error (there is nothing that could fail).
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    // Create jig with no repos
    jig_cmd(root.path(), mount.path())
        .args(["create", "empty-sync"])
        .assert()
        .success();

    jig_cmd(root.path(), mount.path())
        .args(["sync", "empty-sync"])
        .assert()
        .success()
        .stdout(predicate::str::contains("no repos to sync"));
}

#[test]
fn test_sync_empty_source_is_noop() {
    // An empty source repo has an unborn `main` (no `refs/heads/main`), so a
    // fetch transfers nothing and `<remote>/main` does not resolve. Sync must
    // report a clean no-op success rather than crashing on a missing
    // `FETCH_HEAD` (the `ambiguous argument 'FETCH_HEAD'` regression).
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_empty_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "sync-empty", "--repo", &repo_spec])
        .assert()
        .success();

    jig_cmd(root.path(), mount.path())
        .args(["sync", "sync-empty"])
        .assert()
        .success()
        .stdout(predicate::str::contains("no-op"))
        .stdout(predicate::str::contains("has no branch \"main\""));
}

#[test]
fn test_sync_missing_branch_is_noop() {
    // Requesting a branch the (non-empty) source does not have is the same
    // no-op: `<remote>/<branch>` does not resolve, so there is nothing to pull.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "sync-missing-branch", "--repo", &repo_spec])
        .assert()
        .success();

    jig_cmd(root.path(), mount.path())
        .args(["sync", "sync-missing-branch", "--branch", "no-such-branch"])
        .assert()
        .success()
        .stdout(predicate::str::contains("no-op"))
        .stdout(predicate::str::contains("no-such-branch"));
}

#[test]
fn test_sync_idempotent_when_no_new_commits() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "sync-idem", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/sync-idem/repos/writable/fixture-repo");

    let before_oid = branch_oid(&jig_repo, "main");

    // Sync with no upstream changes
    jig_cmd(root.path(), mount.path())
        .args(["sync", "sync-idem"])
        .assert()
        .success();

    let after_oid = branch_oid(&jig_repo, "main");
    assert_eq!(before_oid, after_oid, "main should be unchanged when source has not advanced");
}

#[test]
fn test_sync_multiple_upstream_commits() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "sync-multi", "--repo", &repo_spec])
        .assert()
        .success();

    // Add multiple commits to source
    let oid_a = add_commit(&source, "a.txt", "a\n", "commit a");
    let oid_b = add_commit(&source, "b.txt", "b\n", "commit b");
    let final_oid = add_commit(&source, "c.txt", "c\n", "commit c");

    // Sync should bring all of them
    jig_cmd(root.path(), mount.path())
        .args(["sync", "sync-multi"])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/sync-multi/repos/writable/fixture-repo");

    // Branch should point to the latest commit
    assert_eq!(branch_oid(&jig_repo, "main"), final_oid);

    // All three commits should be reachable
    assert!(commit_reachable(&jig_repo, &oid_a, "main"));
    assert!(commit_reachable(&jig_repo, &oid_b, "main"));
    assert!(commit_reachable(&jig_repo, &final_oid, "main"));
}

#[test]
fn test_sync_converges_all_repos_including_readonly() {
    // No --repo: sync reconciles every repo in the jig toward its source,
    // read-only repos included. A read-only repo has no jj to reconcile its
    // working copy, so sync must advance both its branch ref AND its checkout.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fix_rw = TempDir::new().unwrap();
    let fix_ro = TempDir::new().unwrap();
    let source_rw = create_fixture_repo(fix_rw.path());
    let source_ro = create_fixture_repo(fix_ro.path());

    let spec_rw = format!("{}:rw:app", source_rw.display());
    let spec_ro = format!("{}:ro:lib", source_ro.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "converge", "--repo", &spec_rw, "--repo", &spec_ro])
        .assert()
        .success();

    // Advance both upstreams.
    let new_rw = add_commit(&source_rw, "rw-new.txt", "rw\n", "advance rw");
    let new_ro = add_commit(&source_ro, "ro-new.txt", "ro\n", "advance ro");

    jig_cmd(root.path(), mount.path())
        .args(["sync", "converge"])
        .assert()
        .success()
        .stdout(predicate::str::contains("app"))
        .stdout(predicate::str::contains("lib"));

    let rw_repo = root.path().join("data/converge/repos/writable/app");
    let ro_repo = root.path().join("data/converge/repos/readonly/lib");

    // Both branch refs advanced to their sources.
    assert_eq!(branch_oid(&rw_repo, "main"), new_rw, "writable branch should advance");
    assert_eq!(branch_oid(&ro_repo, "main"), new_ro, "read-only branch should advance");

    // The read-only repo's WORKING TREE must reflect the new commit (proving
    // the checkout was refreshed, not just the ref).
    assert!(
        ro_repo.join("ro-new.txt").exists(),
        "read-only repo working tree should be refreshed to the new source state"
    );
}

#[test]
fn test_sync_unknown_repo_flag_errors() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "filter-jig", "--repo", &repo_spec])
        .assert()
        .success();

    jig_cmd(root.path(), mount.path())
        .args(["sync", "filter-jig", "--repo", "no-such-repo"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found in jig"))
        .stderr(predicate::str::contains("Available repos"));
}

#[test]
fn test_sync_dry_run_previews_without_mutating() {
    // --dry-run reports the plan ("would update") but must not move the branch
    // ref; a real sync afterward applies it.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "sync-dry", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root.path().join("data/sync-dry/repos/writable/fixture-repo");
    let before_oid = branch_oid(&jig_repo, "main");

    let new_oid = add_commit(&source, "dry.txt", "dry\n", "upstream advance");
    assert_ne!(before_oid, new_oid);

    // Dry run: reports the plan, touches nothing.
    jig_cmd(root.path(), mount.path())
        .args(["sync", "sync-dry", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Dry run"))
        .stdout(predicate::str::contains("would update"));

    assert_eq!(
        branch_oid(&jig_repo, "main"),
        before_oid,
        "dry run must not move the branch ref"
    );

    // Real sync applies it.
    jig_cmd(root.path(), mount.path())
        .args(["sync", "sync-dry"])
        .assert()
        .success()
        .stdout(predicate::str::contains("updated"));

    assert_eq!(
        branch_oid(&jig_repo, "main"),
        new_oid,
        "real sync should advance the branch ref"
    );
}

// ============================================================================
// Merge tests
// ============================================================================

#[test]
fn test_merge_exports_jig_work_to_source() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "merge-test", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/merge-test/repos/writable/fixture-repo");

    let source_before = head_oid(&source);

    // Add a commit inside the jig copy
    add_commit(&jig_repo, "agent-work.txt", "agent output\n", "agent work");

    let jig_head = head_oid(&jig_repo);

    // Merge should fast-forward source's main branch
    jig_cmd(root.path(), mount.path())
        .args(["merge", "merge-test"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Fast-forwarded"));

    // Source's main branch ref should have advanced to include the jig's commit
    let source_main = branch_oid(&source, "main");
    assert_ne!(source_before, source_main, "source main should have advanced");
    assert!(
        commit_reachable(&source, &jig_head, "main"),
        "jig commit should be reachable from source main after merge"
    );
}

#[test]
fn test_merge_into_empty_source_creates_branch() {
    // An empty source repo has an unborn `main` (no `refs/heads/main`). Merging
    // must create that branch at the jig's work, not misreport divergence —
    // both ancestry probes fail against a missing ref, which used to fall
    // through to the "diverged" branch.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_empty_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "merge-empty", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/merge-empty/repos/writable/fixture-repo");

    // First (and only) commit in the jig copy — this is the work to merge back.
    add_commit(&jig_repo, "agent-work.txt", "agent output\n", "agent work");
    let jig_head = head_oid(&jig_repo);

    jig_cmd(root.path(), mount.path())
        .args(["merge", "merge-empty"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created main"))
        .stdout(predicate::str::contains("agent work"));

    // Source's main now exists and points at the jig's commit.
    assert_eq!(
        branch_oid(&source, "main"),
        jig_head,
        "source main should have been created at the jig's commit"
    );
}

#[test]
fn test_merge_dry_run_into_empty_source_does_not_create_branch() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_empty_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "merge-empty-dry", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/merge-empty-dry/repos/writable/fixture-repo");

    add_commit(&jig_repo, "agent-work.txt", "agent output\n", "agent work");

    jig_cmd(root.path(), mount.path())
        .args(["merge", "merge-empty-dry", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Would create main"))
        .stdout(predicate::str::contains("agent work"));

    // Dry run must not create the branch.
    let head_exists = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/main"])
        .current_dir(&source)
        .output()
        .unwrap()
        .status
        .success();
    assert!(!head_exists, "dry-run must not create source main");
}

#[test]
fn test_merge_dry_run_does_not_modify_source() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "merge-dry", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/merge-dry/repos/writable/fixture-repo");

    let source_before = head_oid(&source);

    add_commit(&jig_repo, "dry-file.txt", "dry run\n", "dry commit");

    // Dry run should show commits but not modify source
    jig_cmd(root.path(), mount.path())
        .args(["merge", "merge-dry", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Dry run"))
        .stdout(predicate::str::contains("dry commit"));

    assert_eq!(
        head_oid(&source),
        source_before,
        "dry-run should not modify source"
    );
}

#[test]
fn test_merge_diverged_history_is_rejected() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "merge-diverged", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/merge-diverged/repos/writable/fixture-repo");

    // Diverge the histories: a different commit on main in each repo, both
    // descending from the same base. Neither tip is an ancestor of the other.
    add_commit(&source, "upstream.txt", "upstream change\n", "upstream work");
    add_commit(&jig_repo, "agent.txt", "agent change\n", "agent work");

    let source_before = branch_oid(&source, "main");

    // Merge must fail (non-zero exit) and print the diverged hint on stderr.
    jig_cmd(root.path(), mount.path())
        .args(["merge", "merge-diverged"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("history has diverged"))
        .stderr(predicate::str::contains("jig sync merge-diverged"))
        .stderr(predicate::str::contains(jig_repo.display().to_string()))
        .stderr(predicate::str::contains(source.display().to_string()));

    // The source main ref must be unchanged.
    assert_eq!(
        branch_oid(&source, "main"),
        source_before,
        "source main must not move when merge is rejected for divergence"
    );
}

#[test]
fn test_merge_dry_run_diverged_reports_divergence() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "merge-dry-div", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/merge-dry-div/repos/writable/fixture-repo");

    add_commit(&source, "upstream.txt", "upstream change\n", "upstream work");
    add_commit(&jig_repo, "agent.txt", "agent change\n", "agent work");

    let source_before = branch_oid(&source, "main");

    // Dry run on diverged history: exits 0 (preview), reports divergence,
    // modifies nothing.
    jig_cmd(root.path(), mount.path())
        .args(["merge", "merge-dry-div", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Dry run"))
        .stdout(predicate::str::contains("Diverged — would not merge"));

    assert_eq!(
        branch_oid(&source, "main"),
        source_before,
        "dry-run on diverged history must not modify source"
    );
}

#[test]
fn test_merge_already_merged_reports_up_to_date() {
    // A jig whose work the source already contains must report "already up to
    // date" — not "Fast-forwarded" (the old real-merge no-op) and not "diverged"
    // (the old behavior once the source moved on past the jig). Real and dry-run
    // must agree, and neither moves the source ref.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());
    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "remerge", "--repo", &repo_spec])
        .assert()
        .success();
    let jig_repo = root.path().join("data/remerge/repos/writable/fixture-repo");

    // Merge the jig's work once: a real fast-forward.
    add_commit(&jig_repo, "work.txt", "agent work\n", "agent work");
    jig_cmd(root.path(), mount.path())
        .args(["merge", "remerge"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Fast-forwarded"));
    let after_first = branch_oid(&source, "main");

    // Re-merge with no new work: real merge is a no-op and SAYS so (not
    // "Fast-forwarded"), matching the dry run.
    jig_cmd(root.path(), mount.path())
        .args(["merge", "remerge"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Already up to date"))
        .stdout(predicate::str::contains("No new commits"));
    jig_cmd(root.path(), mount.path())
        .args(["merge", "remerge", "--dry-run"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Already up to date"));
    assert_eq!(
        branch_oid(&source, "main"),
        after_first,
        "an up-to-date merge must not move the source ref"
    );

    // The source moves on independently (as if a second jig merged). Re-merging
    // the first jig must STILL report "up to date", not divergence.
    add_commit(&source, "other.txt", "other work\n", "downstream work");
    let after_other = branch_oid(&source, "main");
    jig_cmd(root.path(), mount.path())
        .args(["merge", "remerge"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Already up to date"));
    assert_eq!(
        branch_oid(&source, "main"),
        after_other,
        "merge must not move the source when its work is already contained"
    );
}

#[test]
fn test_merge_nonexistent_jig() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["merge", "no-such-jig"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("not found"));
}

// ============================================================================
// Dynamic completion tests
// ============================================================================

/// Helper: invoke the binary in completion mode simulating bash Tab press.
/// `words` are the COMP_WORDS tokens, `index` is COMP_CWORD (which word is being completed).
fn complete_bash(root: &Path, words: &[&str], index: usize) -> Vec<String> {
    let mut cmd = Command::cargo_bin("jig").unwrap();
    cmd.env("COMPLETE", "bash")
        .env("_CLAP_COMPLETE_INDEX", index.to_string())
        .env("JIG_ROOT", root)
        .arg("--");
    for w in words {
        cmd.arg(w);
    }
    let output = cmd.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    stdout
        .lines()
        .map(|l| l.to_string())
        .collect()
}

#[test]
fn test_dynamic_completion_jig_names() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    // Create two jigs
    jig_cmd(root.path(), mount.path())
        .args(["create", "alpha"])
        .assert()
        .success();
    jig_cmd(root.path(), mount.path())
        .args(["create", "bravo"])
        .assert()
        .success();

    // Complete `jig status <TAB>` — should include both jig names
    let completions = complete_bash(root.path(), &["jig", "status", ""], 2);
    assert!(
        completions.contains(&"alpha".to_string()),
        "expected 'alpha' in completions: {completions:?}"
    );
    assert!(
        completions.contains(&"bravo".to_string()),
        "expected 'bravo' in completions: {completions:?}"
    );
}

#[test]
fn test_dynamic_completion_jig_name_prefix_filter() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["create", "alpha"])
        .assert()
        .success();
    jig_cmd(root.path(), mount.path())
        .args(["create", "bravo"])
        .assert()
        .success();

    // Complete `jig destroy a<TAB>` — should include alpha but not bravo
    let completions = complete_bash(root.path(), &["jig", "destroy", "a"], 2);
    assert!(
        completions.contains(&"alpha".to_string()),
        "expected 'alpha' in completions: {completions:?}"
    );
    assert!(
        !completions.contains(&"bravo".to_string()),
        "did not expect 'bravo' in completions: {completions:?}"
    );
}

#[test]
fn test_dynamic_completion_across_subcommands() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["create", "myjig"])
        .assert()
        .success();

    // Jig names should complete for status, destroy, merge, sync
    for subcmd in &["status", "destroy", "merge", "sync"] {
        let completions = complete_bash(root.path(), &["jig", subcmd, ""], 2);
        assert!(
            completions.contains(&"myjig".to_string()),
            "expected 'myjig' in completions for `jig {subcmd}`: {completions:?}"
        );
    }
}

#[test]
fn test_sync_then_merge_roundtrip() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    jig_cmd(root.path(), mount.path())
        .args(["create", "roundtrip", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/roundtrip/repos/writable/fixture-repo");

    // 1. Source advances upstream
    let upstream_oid = add_commit(&source, "upstream.txt", "from source\n", "upstream work");

    // 2. Sync pulls it into jig
    jig_cmd(root.path(), mount.path())
        .args(["sync", "roundtrip"])
        .assert()
        .success();
    assert_eq!(branch_oid(&jig_repo, "main"), upstream_oid);

    // 3. Agent does work on top of synced state.
    //    First reset the working tree to match the updated branch so the
    //    new commit builds on the synced state.
    std::process::Command::new("git")
        .args(["reset", "--hard", "main"])
        .current_dir(&jig_repo)
        .output()
        .unwrap();
    let agent_oid = add_commit(&jig_repo, "agent.txt", "from agent\n", "agent work");

    // 4. Merge exports agent work back to source
    jig_cmd(root.path(), mount.path())
        .args(["merge", "roundtrip"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Fast-forwarded"));

    // Source's main branch should include both the upstream and agent commits
    assert!(commit_reachable(&source, &upstream_oid, "main"));
    assert!(commit_reachable(&source, &agent_oid, "main"));
}

// ============================================================================
// Configurable VMM — end-to-end attach/detach against a fake VM manager.
//
// These are the only tests that exercise attach/detach through a real
// subprocess. The fake VMM is a shell script depending only on /bin/sh and
// coreutils, so it runs under the Nix sandbox where systemd is unavailable.
// ============================================================================

/// State recorded by the fake VMM, with absolute paths the script can reach.
struct FakeVmm {
    _dir: TempDir,
    /// Directory holding XDG config (`$XDG_CONFIG_HOME`).
    xdg: std::path::PathBuf,
    /// Directory holding one file per running VM (contents = status token).
    state: std::path::PathBuf,
    /// Append log of every invocation: "<action> <vm>" per line.
    log: std::path::PathBuf,
}

impl FakeVmm {
    /// Write a fake VMM script and a config.toml `[vmm]` table pointing at it.
    /// `start_exit` is the exit code the `start` action returns (0 = success).
    fn new(start_exit: i32) -> Self {
        use std::os::unix::fs::PermissionsExt;

        let dir = TempDir::new().unwrap();
        let base = dir.path();
        let state = base.join("state");
        let log = base.join("vmm.log");
        let script = base.join("fake-vmm");
        let xdg = base.join("xdg");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::create_dir_all(xdg.join("jig")).unwrap();

        let script_body = format!(
            r#"#!/bin/sh
# fake VMM: <action> <vm>
action="$1"
vm="$2"
echo "$action $vm" >> "{log}"
case "$action" in
  start) echo active > "{state}/$vm"; exit {start_exit} ;;
  stop) rm -f "{state}/$vm" ;;
  status) [ -f "{state}/$vm" ] && cat "{state}/$vm" ;;
esac
exit 0
"#,
            log = log.display(),
            state = state.display(),
            start_exit = start_exit,
        );
        std::fs::write(&script, script_body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let config = format!(
            r#"[vmm]
start  = ["{s}", "start", "{{vm}}"]
stop   = ["{s}", "stop", "{{vm}}"]
status = ["{s}", "status", "{{vm}}"]
"#,
            s = script.display(),
        );
        std::fs::write(xdg.join("jig").join("config.toml"), config).unwrap();

        FakeVmm {
            _dir: dir,
            xdg,
            state,
            log,
        }
    }

    fn log_contents(&self) -> String {
        std::fs::read_to_string(&self.log).unwrap_or_default()
    }

    fn is_running(&self, vm: &str) -> bool {
        self.state.join(vm).exists()
    }
}

/// `jig` command wired to use the fake VMM via `XDG_CONFIG_HOME`.
fn jig_cmd_vmm(root: &Path, mount_dir: &Path, vmm: &FakeVmm) -> Command {
    let mut cmd = jig_cmd(root, mount_dir);
    cmd.env("XDG_CONFIG_HOME", &vmm.xdg);
    cmd
}

#[test]
fn test_attach_detach_with_fake_vmm() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());
    let vmm = FakeVmm::new(0);
    let repo_spec = format!("{}:rw", repo.display());

    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["create", "feature", "--repo", &repo_spec])
        .assert()
        .success();

    // Attach: stops first (idempotent), then starts.
    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["attach", "feature", "vm-1"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Attached VM \"vm-1\""));

    // Symlink points at the jig's data dir, VM is running.
    let link = mount.path().join("vm-1");
    assert!(link.is_symlink());
    assert_eq!(
        std::fs::read_link(&link).unwrap(),
        root.path().join("data/feature")
    );
    assert!(vmm.is_running("vm-1"));

    let log = vmm.log_contents();
    let stop_idx = log.find("stop vm-1").expect("stop logged");
    let start_idx = log.find("start vm-1").expect("start logged");
    assert!(stop_idx < start_idx, "attach must stop before starting");

    // Detach: stops the VM and removes the symlink.
    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["detach", "feature"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Detached VM \"vm-1\""));

    assert!(!link.exists());
    assert!(!vmm.is_running("vm-1"));
}

#[test]
fn test_status_reports_failed_and_stale_via_fake_vmm() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());
    let vmm = FakeVmm::new(0);
    let repo_spec = format!("{}:rw", repo.display());

    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["create", "feature", "--repo", &repo_spec])
        .assert()
        .success();
    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["attach", "feature", "vm-1"])
        .assert()
        .success();

    // Force the VM into the failed state; status must report vm_failed.
    std::fs::write(vmm.state.join("vm-1"), "failed\n").unwrap();
    let output = jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["--format", "json", "status", "feature"])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["vm_failed"], true);
    assert_eq!(json["vm_stale"], false);

    // Clear the state (VM stopped externally); status must report vm_stale.
    std::fs::remove_file(vmm.state.join("vm-1")).unwrap();
    let output = jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["--format", "json", "status", "feature"])
        .output()
        .unwrap();
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["vm_stale"], true);
    assert_eq!(json["vm_failed"], false);
}

#[test]
fn test_attach_start_failure_cleans_up_via_fake_vmm() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());
    // Fake VMM whose `start` exits non-zero.
    let vmm = FakeVmm::new(1);
    let repo_spec = format!("{}:rw", repo.display());

    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["create", "feature", "--repo", &repo_spec])
        .assert()
        .success();

    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["attach", "feature", "vm-1"])
        .assert()
        .failure();

    // Symlink must have been rolled back.
    assert!(!mount.path().join("vm-1").exists());
}

// ============================================================================
// Crash-injection recovery tests.
//
// These exercise the `JIG_FAULT_INJECT` hook: a `jig` invocation aborts
// (SIGABRT) at a labelled point, leaving partial on-disk state. A subsequent
// `jig` invocation WITHOUT the env var triggers startup intent recovery, which
// must finish/undo the operation. The fake VMM tracks running state via files,
// so we can prove recovery actually STOPPED the VM, not merely removed a symlink.
// ============================================================================

#[test]
fn test_crash_after_vm_start_recovery_stops_vm() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());
    let vmm = FakeVmm::new(0);
    let repo_spec = format!("{}:rw", repo.display());

    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["create", "feature", "--repo", &repo_spec])
        .assert()
        .success();

    // Attach, but abort immediately after the VM starts and before the intent
    // is cleared. The process dies via SIGABRT (signal 6 / exit code 134).
    let assert = jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .env("JIG_FAULT_INJECT", "after_vm_start")
        .args(["attach", "feature", "vm-1"])
        .assert()
        .failure();
    // It crashed via abort (SIGABRT), not a clean error exit.
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        let status = assert.get_output().status;
        assert!(
            status.signal() == Some(6) || status.code() == Some(134),
            "expected SIGABRT, got {status:?}"
        );
    }

    // Post-crash state: symlink present, VM "running", intent left behind.
    let link = mount.path().join("vm-1");
    assert!(link.is_symlink(), "symlink should exist after crash");
    assert!(vmm.is_running("vm-1"), "VM should be running after crash");

    // Run any jig command WITHOUT the fault env var. Startup recovery reads the
    // VmStarted intent and must stop the VM and remove the symlink.
    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["list"])
        .assert()
        .success();

    // The mount symlink is gone...
    assert!(!link.exists(), "recovery should remove the stale symlink");
    // ...AND the VM was actually stopped. This is the load-bearing assertion:
    // with the pre-fix SymlinkUpdated intent, recovery would only remove the
    // symlink and this VM would still be running.
    assert!(
        !vmm.is_running("vm-1"),
        "recovery must STOP the orphaned VM, not just remove the symlink"
    );
    // And recovery must have run a stop for vm-1 during the recovery invocation.
    assert!(
        vmm.log_contents().matches("stop vm-1").count() >= 1,
        "recovery should have invoked the VMM stop command for vm-1"
    );
}

#[test]
fn test_crash_after_data_removed_recovery_finishes_destroy() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());
    let vmm = FakeVmm::new(0);
    let repo_spec = format!("{}:rw", repo.display());

    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["create", "doomed", "--repo", &repo_spec])
        .assert()
        .success();

    let meta_file = root.path().join("meta/doomed.toml");
    let data_dir = root.path().join("data/doomed");
    assert!(meta_file.exists());
    assert!(data_dir.exists());

    // Destroy, but abort after the data dir is removed and before the meta file
    // is removed / intent cleared.
    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .env("JIG_FAULT_INJECT", "after_data_removed")
        .args(["destroy", "doomed", "--force"])
        .assert()
        .failure();

    // Post-crash: data gone, but meta still present (half-destroyed).
    assert!(!data_dir.exists(), "data dir should be removed before the crash");
    assert!(meta_file.exists(), "meta should remain after the crash");

    // Recovery invocation (no fault env) finishes the cleanup.
    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["list"])
        .assert()
        .success();

    // Jig is fully gone: no meta, no data, no stale intent.
    assert!(!meta_file.exists(), "recovery should remove the meta file");
    assert!(!data_dir.exists());

    // doctor reports a clean system (no orphaned state, no stale intents).
    jig_cmd_vmm(root.path(), mount.path(), &vmm)
        .args(["doctor"])
        .assert()
        .success()
        .stdout(predicate::str::contains("All clear"));
}

#[test]
fn test_crash_mid_create_recovery_cleans_partial_jig() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let repo = create_fixture_repo(fixtures.path());
    let repo_spec = format!("{}:rw", repo.display());

    // Create, but abort after the directory tree is built and before any repo is
    // cloned or the meta file is written. The RollbackGuard cannot fire on abort,
    // so the partial data dir is left for intent recovery to clean up.
    let assert = jig_cmd(root.path(), mount.path())
        .env("JIG_FAULT_INJECT", "mid_create")
        .args(["create", "halfborn", "--repo", &repo_spec])
        .assert()
        .failure();
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        let status = assert.get_output().status;
        assert!(
            status.signal() == Some(6) || status.code() == Some(134),
            "expected SIGABRT, got {status:?}"
        );
    }

    // Post-crash: partial data dir exists, but no meta file (write_meta never ran).
    let meta_file = root.path().join("meta/halfborn.toml");
    let data_dir = root.path().join("data/halfborn");
    assert!(data_dir.exists(), "partial data dir should exist after the crash");
    assert!(!meta_file.exists(), "meta should not exist (crash was before write_meta)");

    // Recovery invocation (no fault env) reads the stale Create intent and removes
    // the partial data dir.
    jig_cmd(root.path(), mount.path())
        .args(["list"])
        .assert()
        .success();

    // No trace of the partial jig, and no stale intent.
    assert!(!data_dir.exists(), "recovery should remove the partial data dir");
    assert!(!meta_file.exists());
    jig_cmd(root.path(), mount.path())
        .args(["doctor"])
        .assert()
        .success()
        .stdout(predicate::str::contains("All clear"));

    // Load-bearing: the name is fully reclaimed — a fresh create succeeds rather
    // than failing with JigExists on leftover state.
    jig_cmd(root.path(), mount.path())
        .args(["create", "halfborn", "--repo", &repo_spec])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created jig \"halfborn\""));
}

// ============================================================================
// jj-colocated fixture tests (Phase 5)
//
// Every other fixture in this file is a plain git repo, so `jj git export` /
// `jj git import` in src/exec.rs short-circuit to `Ok(false)` (no `.jj` dir)
// and the jj-dependent behaviour — the heart of the agent contract — goes
// untested. These tests build a real jj-colocated repo (exactly what
// `jig create` produces when jj is on PATH) and drive the paths that depend
// on it: merge's `jj git export` → git ref → fast-forward, destroy's
// unmerged-work visibility boundary, and status/list against a real workspace.
//
// Hermeticity: `jj` reads its user identity from the config file named by
// `$JJ_CONFIG`. We point it at a temp file containing a name/email so the
// fixture's jj invocations work under `nix build`, which runs with a fresh
// empty `$HOME` and no global jj config. `jig`'s own jj calls (init/import/
// export) do not create commits and so need no identity; `jig create` runs
// `jj git init --colocate` regardless. jj is provided to the sandbox via
// `nativeCheckInputs = [ git jujutsu ]` in nix/package.nix.
// ============================================================================

/// Run a jj subcommand in `repo` with a fully isolated, hermetic config,
/// asserting success.
///
/// jj layers config from `$HOME`/`$XDG_CONFIG_HOME` *and* `$JJ_CONFIG`, so
/// setting `JJ_CONFIG` alone is not enough — a host user config (e.g. one that
/// defines `immutable_heads()`/`trunk()` referencing `main@origin`) would still
/// be read and break commands in a repo that has no `origin` remote. We point
/// `HOME` and `XDG_CONFIG_HOME` at empty temp dirs and supply identity via
/// `JJ_CONFIG`, so the only config jj sees is ours. This makes the fixture
/// behave identically in the dev shell and under `nix build` (empty `$HOME`).
fn jj(repo: &Path, args: &[&str]) {
    let cfg = jj_config_file(repo);
    let iso_home = repo.join(".jj-test-home");
    std::fs::create_dir_all(&iso_home).unwrap();
    let out = std::process::Command::new("jj")
        .args(args)
        .current_dir(repo)
        .env("HOME", &iso_home)
        .env("XDG_CONFIG_HOME", &iso_home)
        .env("JJ_CONFIG", &cfg)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "jj {:?} failed in {}: {}",
        args,
        repo.display(),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// Path to (creating if needed) a hermetic jj config file with a test identity,
/// stored next to the repo so it is reused across calls for that repo.
fn jj_config_file(repo: &Path) -> std::path::PathBuf {
    let cfg = repo.join(".jj-test-config.toml");
    if !cfg.exists() {
        std::fs::write(
            &cfg,
            "[user]\nname = \"Test\"\nemail = \"test@test.com\"\n",
        )
        .unwrap();
    }
    cfg
}

/// Like [`jj`] but returns stdout (asserting success), for inspecting jj state.
fn jj_capture(repo: &Path, args: &[&str]) -> String {
    let cfg = jj_config_file(repo);
    let iso_home = repo.join(".jj-test-home");
    std::fs::create_dir_all(&iso_home).unwrap();
    let out = std::process::Command::new("jj")
        .args(args)
        .current_dir(repo)
        .env("HOME", &iso_home)
        .env("XDG_CONFIG_HOME", &iso_home)
        .env("JJ_CONFIG", &cfg)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "jj {:?} failed in {}: {}",
        args,
        repo.display(),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

/// Create a git repo AND colocate jj on top of it, mirroring what `jig create`
/// produces for a writable repo. Returns the repo path. The repo has one
/// initial git commit on `main`, then `jj git init --colocate` is run so the
/// repo has a real `.jj/` directory and a usable jj workspace.
fn create_jj_fixture_repo(dir: &Path) -> std::path::PathBuf {
    let repo = dir.join("jj-fixture-repo");
    std::fs::create_dir_all(&repo).unwrap();

    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&repo)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };

    git(&["init", "--initial-branch=main"]);
    git(&["config", "user.email", "test@test.com"]);
    git(&["config", "user.name", "Test"]);
    std::fs::write(repo.join("README.md"), "# jj fixture\n").unwrap();
    // The hermetic `jj()` helper stores its isolated HOME and config *inside*
    // the repo dir (`.jj-test-home/`, `.jj-test-config.toml`). Ignore them so
    // jj never snapshots them into the working copy — otherwise diff/progress
    // metrics would count the test harness's own files. jj honours .gitignore.
    std::fs::write(
        repo.join(".gitignore"),
        ".jj-test-home/\n.jj-test-config.toml\n",
    )
    .unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);

    // Colocate jj. `jj git init --colocate` imports the existing git history
    // and creates `.jj/`; it does not create commits, so no identity needed.
    jj(&repo, &["git", "init", "--colocate"]);

    repo
}

/// A `jig` command whose jj subprocesses see ONLY a hermetic config — the same
/// isolation `jj()` uses (empty `HOME`/`XDG_CONFIG_HOME`, identity via
/// `JJ_CONFIG`). jig's progress queries (`status` / `list --verbose`) run
/// revsets like `mutable()`/`::main` that depend on jj config (`trunk()`,
/// `immutable_heads()`); a host user config referencing `main@origin` (with no
/// `origin` remote) perturbs them. Under `nix build` `HOME` is empty so this is
/// moot, but in the dev shell jig would inherit the host config. Isolating here
/// makes the dev-shell run behave identically to `nix build`.
fn jig_cmd_jj_isolated(root: &Path, mount_dir: &Path, iso_home: &Path) -> Command {
    let cfg = iso_home.join("jj-config.toml");
    if !cfg.exists() {
        std::fs::create_dir_all(iso_home).unwrap();
        std::fs::write(&cfg, "[user]\nname = \"Test\"\nemail = \"test@test.com\"\n").unwrap();
    }
    let mut cmd = jig_cmd(root, mount_dir);
    cmd.env("HOME", iso_home)
        .env("XDG_CONFIG_HOME", iso_home)
        .env("JJ_CONFIG", &cfg);
    cmd
}

/// Read the git OID a jj bookmark/branch resolves to inside a colocated repo.
fn git_ref_oid(repo: &Path, refname: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "--quiet", refname])
        .current_dir(repo)
        .output()
        .unwrap();
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

#[test]
fn test_jj_merge_exports_bookmark_and_fast_forwards() {
    // Covers: merge's `jj git export` (returns true for a real `.jj` repo) →
    // git ref → fast-forward. The new work is authored as a jj change and the
    // `main` bookmark is advanced via jj, so the commit only reaches the
    // source repo through the jj→git export boundary that merge relies on.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-merge", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/jj-merge/repos/writable/jj-fixture-repo");
    // The jig copy must itself be jj-colocated (jig create ran the colocate).
    assert!(
        jig_repo.join(".jj").exists(),
        "jig copy should be jj-colocated"
    );

    let source_before = branch_oid(&source, "main");

    // Agent authors work as a jj change and advances `main` via jj (not git).
    std::fs::write(jig_repo.join("agent.txt"), "agent jj output\n").unwrap();
    jj(&jig_repo, &["describe", "-m", "agent jj work"]);
    jj(&jig_repo, &["bookmark", "set", "main", "-r", "@"]);
    jj(&jig_repo, &["new"]);

    let jj_main_oid = git_ref_oid(&jig_repo, "refs/heads/main").unwrap();
    assert_ne!(
        jj_main_oid, source_before,
        "jj-authored commit should have advanced the jig's main"
    );

    // Merge fast-forwards the source's main to include the jj-authored commit.
    jig_cmd(root.path(), mount.path())
        .args(["merge", "jj-merge"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Fast-forwarded"));

    let source_after = branch_oid(&source, "main");
    assert_ne!(
        source_before, source_after,
        "source main should advance after merging jj work"
    );
    assert!(
        commit_reachable(&source, &jj_main_oid, "main"),
        "jj-authored commit must be reachable from source main after merge"
    );
}

#[test]
fn test_jj_merge_warns_about_unbookmarked_work() {
    // Covers: merge warns when the jig holds committed work on no bookmark.
    // This is the "committed in jj but forgot to advance the bookmark" trap —
    // merge is a no-op (nothing bookmarked to fast-forward) but must not let the
    // anonymous work pass silently. Warning is advisory; merge still succeeds.
    //
    // Two independent jigs (no re-bookmarking after a merge): interleaving the
    // jig process's jj calls with the `jj()` helper on one colocated working
    // copy is racy, so each scenario does its jj setup once, up front.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let iso_home = root.path().join(".jig-jj-home");

    // --- Scenario A: anonymous work → no-op merge + warning. ---
    let source_a = create_jj_fixture_repo(fixtures.path());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-warn", "--repo", &format!("{}:rw", source_a.display())])
        .assert()
        .success();
    let jig_a = root.path().join("data/jj-warn/repos/writable/jj-fixture-repo");
    // Commit work in the default workspace but never advance the `main`
    // bookmark, exactly like forgetting to bookmark. merge fetches only branches
    // (bookmarks), so this work has no ref to fetch and is left behind — the
    // jig's detached git HEAD pointing at it is irrelevant. `main` stays at init.
    std::fs::write(jig_a.join("wip.txt"), "unbookmarked agent work\n").unwrap();
    jj(&jig_a, &["describe", "-m", "unbookmarked committed work"]);
    jj(&jig_a, &["new"]);

    // Human output: merge succeeds (carrying nothing new) and emits the advisory
    // warning on stderr. (Isolated jj config: the warning runs a `mutable()`
    // revset — see jig_cmd_jj_isolated.)
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["merge", "jj-warn"])
        .assert()
        .success()
        .stderr(predicate::str::contains("on no bookmark"))
        .stderr(predicate::str::contains("jj bookmark set main"));

    // JSON: the structured `warning` field carries the advisory.
    let out = jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["--format", "json", "merge", "jj-warn"])
        .output()
        .unwrap();
    assert!(out.status.success(), "merge failed: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let warning = v["warning"].as_str().expect("warning field present");
    assert!(warning.contains("on no bookmark"), "got: {warning}");
    assert!(warning.contains("jj bookmark set main"), "got: {warning}");

    // --- Scenario B: same work but bookmarked onto main → FF, no warning. ---
    let source_b = create_jj_fixture_repo(&fixtures.path().join("b"));
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-clean", "--repo", &format!("{}:rw", source_b.display())])
        .assert()
        .success();
    let jig_b = root.path().join("data/jj-clean/repos/writable/jj-fixture-repo");
    std::fs::write(jig_b.join("wip.txt"), "bookmarked agent work\n").unwrap();
    jj(&jig_b, &["describe", "-m", "bookmarked work"]);
    jj(&jig_b, &["bookmark", "set", "main", "-r", "@"]);
    jj(&jig_b, &["new"]);

    let out = jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["--format", "json", "merge", "jj-clean"])
        .output()
        .unwrap();
    assert!(out.status.success(), "merge failed: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(v["warning"].is_null(), "no warning when bookmarked: {}", v["warning"]);
    assert!(
        v["summary"].as_str().unwrap().contains("Fast-forwarded"),
        "got: {}",
        v["summary"]
    );
}

#[test]
fn test_jj_merge_no_warning_for_mid_edit_working_copy() {
    // Regression for the merge warning's `~ working_copies()` term: an ordinary
    // mid-edit working copy (non-empty, unbookmarked `@`, with no separate
    // committed-but-unbookmarked stack) must NOT trip the advisory warning, or
    // the warning would fire on nearly every merge and be trained away.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let iso_home = root.path().join(".jig-jj-home");
    let source = create_jj_fixture_repo(fixtures.path());

    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-midedit", "--repo", &format!("{}:rw", source.display())])
        .assert()
        .success();
    let jig_repo = root.path().join("data/jj-midedit/repos/writable/jj-fixture-repo");

    // Dirty the working copy but make no commit and set no bookmark: `@` is the
    // only off-bookmark, non-empty commit — exactly the case `working_copies()`
    // must exclude. (jj auto-snapshots `@` on the next jj invocation.)
    std::fs::write(jig_repo.join("scratch.txt"), "work in progress\n").unwrap();

    let out = jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["--format", "json", "merge", "jj-midedit"])
        .output()
        .unwrap();
    assert!(out.status.success(), "merge failed: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(
        v["warning"].is_null(),
        "mid-edit working copy must not warn: {}",
        v["warning"]
    );
}

#[test]
fn test_jj_merge_warns_about_empty_described_commit() {
    // Regression for the merge warning's blank-exclusion: a committed,
    // unbookmarked, *empty-but-described* commit (e.g. a milestone marker the
    // agent described but left contentless) is unbookmarked work merge cannot
    // move. The old `~ empty()` term dropped it and merge passed silently; the
    // `~ (empty() & description(exact:""))` rule keeps it, so the advisory fires.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let iso_home = root.path().join(".jig-jj-home");
    let source = create_jj_fixture_repo(fixtures.path());

    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-emptydesc", "--repo", &format!("{}:rw", source.display())])
        .assert()
        .success();
    let jig_repo = root.path().join("data/jj-emptydesc/repos/writable/jj-fixture-repo");

    // Describe `@` with NO file edits, then `jj new`: the described-but-empty
    // commit becomes `@-` (a committed, unbookmarked, non-working-copy commit),
    // and the fresh `@` on top is blank (empty + no description), excluded by
    // both `working_copies()` and the blank rule.
    jj(&jig_repo, &["describe", "-m", "empty milestone, no edits"]);
    jj(&jig_repo, &["new"]);

    let out = jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["--format", "json", "merge", "jj-emptydesc"])
        .output()
        .unwrap();
    assert!(out.status.success(), "merge failed: {}", String::from_utf8_lossy(&out.stderr));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let warning = v["warning"].as_str().expect("warning field present");
    assert!(warning.contains("on no bookmark"), "got: {warning}");
}

#[test]
fn test_jj_merge_targets_requested_branch_not_head() {
    // Regression: merge must advance the requested branch (`<remote>/<branch>`),
    // not whatever the jig copy's detached git HEAD points at. Here `main` stays
    // at init while a different bookmark `feature` carries the work AND the jig's
    // HEAD sits on it. `jig merge` (branch=main) must be a no-op, NOT a
    // fast-forward of the source's main to feature's commit.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let iso_home = root.path().join(".jig-jj-home");
    let source = create_jj_fixture_repo(fixtures.path());

    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-branch", "--repo", &format!("{}:rw", source.display())])
        .assert()
        .success();
    let jig_repo = root.path().join("data/jj-branch/repos/writable/jj-fixture-repo");

    let init = branch_oid(&source, "main");
    // Work on `feature`, then `jj new` so the jig's git HEAD (=@-) lands on
    // feature's commit while `main` stays at init.
    std::fs::write(jig_repo.join("f.txt"), "feature work\n").unwrap();
    jj(&jig_repo, &["describe", "-m", "feature work"]);
    jj(&jig_repo, &["bookmark", "set", "feature", "-r", "@"]);
    jj(&jig_repo, &["new"]);
    // Sanity: the jig's detached HEAD is on feature's tip, not main.
    let feature_oid = git_ref_oid(&jig_repo, "refs/heads/feature").unwrap();
    assert_eq!(git_ref_oid(&jig_repo, "HEAD").unwrap(), feature_oid);

    // Merge main: must NOT advance source main to feature's commit.
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["merge", "jj-branch"])
        .assert()
        .success();
    assert_eq!(
        branch_oid(&source, "main"),
        init,
        "merge --branch main must not fast-forward to a different bookmark's commit"
    );

    // Merging a branch the jig copy does not have errors clearly.
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["merge", "jj-branch", "--branch", "no-such-branch"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("no branch \"no-such-branch\""));
}

#[test]
fn test_jj_destroy_blocked_by_unmerged_bookmark() {
    // Covers: destroy's unmerged-work check against real jj bookmarks where
    // `jj git export` succeeds and reveals unmerged work → blocked with
    // JigError::UnmergedWork; and that --force overrides it.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-destroy", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/jj-destroy/repos/writable/jj-fixture-repo");

    // Agent creates a jj change on a NEW bookmark not reachable from source.
    std::fs::write(jig_repo.join("wip.txt"), "unmerged agent work\n").unwrap();
    jj(&jig_repo, &["describe", "-m", "unmerged work"]);
    jj(&jig_repo, &["bookmark", "create", "agentwork", "-r", "@"]);
    jj(&jig_repo, &["new"]);

    // The bookmark must exist as a git ref (exported) and be off main.
    assert!(
        git_ref_oid(&jig_repo, "refs/heads/agentwork").is_some(),
        "bookmark should be exported to a git ref"
    );

    // Destroy without --force is blocked: real unmerged work was revealed by
    // the jj-native unmerged-work check. (Isolated jj config: the check runs a
    // `mutable()` revset, which depends on jj's trunk()/immutable_heads() — see
    // jig_cmd_jj_isolated.)
    let iso_home = root.path().join(".jig-jj-home");
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["destroy", "jj-destroy"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unmerged work"))
        .stderr(predicate::str::contains("To force destroy"));

    // Jig still exists (block must not delete anything).
    assert!(root.path().join("data/jj-destroy").exists());
    assert!(root.path().join("meta/jj-destroy.toml").exists());

    // --force overrides the check and destroys the jig.
    jig_cmd(root.path(), mount.path())
        .args(["destroy", "jj-destroy", "--force"])
        .assert()
        .success();
    assert!(!root.path().join("data/jj-destroy").exists());
    assert!(!root.path().join("meta/jj-destroy.toml").exists());
}

#[test]
fn test_jj_destroy_allowed_after_merge() {
    // Covers: a jig whose jj work HAS been merged can be destroyed without
    // --force. The unmerged-work check finds nothing local-only because the
    // merge fast-forwarded the source to include the jj commit.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-merged", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/jj-merged/repos/writable/jj-fixture-repo");

    // Advance main via jj, then merge it back so the work is reachable from
    // the source. After that the unmerged-work check should pass.
    std::fs::write(jig_repo.join("done.txt"), "merged agent work\n").unwrap();
    jj(&jig_repo, &["describe", "-m", "work to merge"]);
    jj(&jig_repo, &["bookmark", "set", "main", "-r", "@"]);
    jj(&jig_repo, &["new"]);

    jig_cmd(root.path(), mount.path())
        .args(["merge", "jj-merged"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Fast-forwarded"));

    // Destroy WITHOUT --force succeeds: nothing is unmerged. (Isolated jj
    // config: the jj-native check runs a `mutable()` revset — see
    // jig_cmd_jj_isolated.)
    let iso_home = root.path().join(".jig-jj-home");
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["destroy", "jj-merged"])
        .assert()
        .success();
    assert!(!root.path().join("data/jj-merged").exists());
}

#[test]
fn test_jj_destroy_blocked_when_export_fails() {
    // Covers: the "`jj git export` fails for a repo that has a `.jj/`
    // directory → destroy blocked" branch (DESIGN "Visibility boundary for
    // destroy"). We corrupt the jig copy's `.jj/` so `jj git export` errors;
    // git_export then returns Ok(false) while `.jj` exists, which destroy
    // treats as "cannot verify merge status" and blocks (overridable by
    // --force).
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-broken", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/jj-broken/repos/writable/jj-fixture-repo");
    assert!(jig_repo.join(".jj").exists());

    // Corrupt the jj store so `jj git export` fails but `.jj/` still exists.
    std::fs::remove_dir_all(jig_repo.join(".jj/repo")).unwrap();
    std::fs::write(jig_repo.join(".jj/repo"), "garbage\n").unwrap();

    jig_cmd(root.path(), mount.path())
        .args(["destroy", "jj-broken"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("jj changes cannot be verified"));

    // Still present; --force overrides the blocked check.
    assert!(root.path().join("data/jj-broken").exists());
    jig_cmd(root.path(), mount.path())
        .args(["destroy", "jj-broken", "--force"])
        .assert()
        .success();
    assert!(!root.path().join("data/jj-broken").exists());
}

#[test]
fn test_jj_destroy_blocked_by_unverifiable_workspace() {
    // Strict backstop for the multi-workspace blind spot: a second jj workspace
    // with on-disk edits but NO description has a blank *recorded* `@`, so the
    // unmerged-commit check (run from the primary workspace) sees nothing — jj
    // never snapshotted those edits and exposes no path to reach the workspace
    // and do so. Destroy must refuse rather than silently discard whatever is in
    // that workspace's working tree. `--force` overrides; `jj workspace forget`
    // clears the block.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-unverif", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/jj-unverif/repos/writable/jj-fixture-repo");

    // Add a second workspace and leave on-disk edits in it that are never
    // snapshotted (no jj command runs there after the edit) and never described.
    // Its recorded `@` stays blank, so log_unmerged finds nothing.
    let agent_ws = root.path().join("agent-ws");
    jj(
        &jig_repo,
        &["workspace", "add", "--name", "agent", agent_ws.to_str().unwrap()],
    );
    std::fs::write(agent_ws.join("scratch.txt"), "un-snapshotted edits\n").unwrap();

    // Sanity: from the primary workspace there is no recorded unmerged work —
    // only the (blank) workspace placeholders exist beyond main.
    let unmerged_view = jj_capture(
        &jig_repo,
        &[
            "log",
            "--no-graph",
            "-r",
            "::visible_heads() ~ ::main ~ (empty() & description(exact:\"\"))",
            "-T",
            "change_id.shortest(8) ++ \"\\n\"",
        ],
    );
    assert!(
        unmerged_view.trim().is_empty(),
        "no recorded unmerged work expected, got:\n{unmerged_view}"
    );

    // Destroy without --force must be blocked by the workspace backstop.
    let iso_home = root.path().join(".jig-jj-home");
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["destroy", "jj-unverif"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("cannot inspect"))
        .stderr(predicate::str::contains("agent"))
        .stderr(predicate::str::contains("jj workspace forget"))
        .stderr(predicate::str::contains("--force"));
    assert!(
        root.path().join("data/jj-unverif").exists(),
        "block must not delete anything"
    );

    // Forgetting the workspace clears the block: destroy then succeeds without
    // --force (nothing recorded is unmerged, and no extra workspace remains).
    jj(&jig_repo, &["workspace", "forget", "agent"]);
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["destroy", "jj-unverif"])
        .assert()
        .success();
    assert!(!root.path().join("data/jj-unverif").exists());
}

#[test]
fn test_jj_destroy_force_overrides_unverifiable_workspace() {
    // The `--force` escape hatch must bypass the workspace backstop too.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-unverif-force", "--repo", &format!("{}:rw", source.display())])
        .assert()
        .success();
    let jig_repo = root
        .path()
        .join("data/jj-unverif-force/repos/writable/jj-fixture-repo");
    let agent_ws = root.path().join("agent-ws");
    jj(
        &jig_repo,
        &["workspace", "add", "--name", "agent", agent_ws.to_str().unwrap()],
    );

    jig_cmd(root.path(), mount.path())
        .args(["destroy", "jj-unverif-force", "--force"])
        .assert()
        .success();
    assert!(!root.path().join("data/jj-unverif-force").exists());
}

#[test]
fn test_jj_destroy_blocked_by_unbookmarked_commit() {
    // Regression: committed jj work that was never put on a bookmark has no git
    // ref, so the git-only unmerged-work check (git refs == exported bookmarks)
    // cannot see it. The jj-native check must catch it so destroy refuses to
    // silently discard it. This is the exact "merge is a no-op, then destroy
    // drops everything" data-loss scenario the check exists to prevent.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-unbookmarked", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/jj-unbookmarked/repos/writable/jj-fixture-repo");

    // Agent commits real work but never advances a bookmark: `main` stays at the
    // initial commit, so nothing is exported to a git ref beyond it.
    std::fs::write(jig_repo.join("wip.txt"), "unbookmarked agent work\n").unwrap();
    jj(&jig_repo, &["describe", "-m", "committed but unbookmarked"]);
    jj(&jig_repo, &["new"]);

    // Sanity: the work is genuinely invisible to git — `main` is the only branch
    // and it has not moved, so a git-branch comparison would see nothing.
    let main_oid = git_ref_oid(&jig_repo, "refs/heads/main").unwrap();
    assert_eq!(
        main_oid,
        branch_oid(&source, "main"),
        "main must be unmoved, so the commit is reachable from no git ref"
    );

    // Destroy without --force must be blocked by the jj-native check.
    let iso_home = root.path().join(".jig-jj-home");
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["destroy", "jj-unbookmarked"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unmerged work"))
        .stderr(predicate::str::contains("To force destroy"));
    assert!(
        root.path().join("data/jj-unbookmarked").exists(),
        "block must not delete anything"
    );

    // The jj-owned temp remote must leave no residue: after the check, no
    // `<bookmark>@jig-check-*` remote bookmark may linger in jj's view.
    let remotes = jj_capture(&jig_repo, &["bookmark", "list", "--all-remotes"]);
    assert!(
        !remotes.contains("jig-check"),
        "temp jj remote bookmarks should be forgotten, got:\n{remotes}"
    );

    // --force overrides and destroys the jig.
    jig_cmd(root.path(), mount.path())
        .args(["destroy", "jj-unbookmarked", "--force"])
        .assert()
        .success();
    assert!(!root.path().join("data/jj-unbookmarked").exists());
}

#[test]
fn test_jj_destroy_blocked_by_described_change_in_other_workspace() {
    // Regression: in a multi-workspace jig, destroy runs jj from the PRIMARY
    // workspace, and jj only snapshots the workspace it is invoked from. A
    // second workspace's `@` therefore reads as `empty()` from the primary view
    // even when it holds real on-disk edits, because those edits were never
    // snapshotted. The old gate revset (`~ empty()`) dropped it outright, so
    // destroy silently discarded the agent's current change. `jj describe`
    // records the description into the repo immediately, so guarding any
    // *described* commit (`~ (empty() & description(exact:"")))`) recovers it.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-otherws", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/jj-otherws/repos/writable/jj-fixture-repo");

    // Add a second jj workspace = the agent's "current workspace", separate from
    // the primary workspace destroy will run jj from.
    let agent_ws = root.path().join("agent-ws");
    jj(
        &jig_repo,
        &["workspace", "add", "--name", "agent", agent_ws.to_str().unwrap()],
    );

    // In the agent workspace: describe the change (recorded in the repo now),
    // THEN write file edits and do NOT run any further jj command there — so the
    // edits stay un-snapshotted, exactly the state destroy sees from the primary
    // workspace. The recorded change is empty-with-a-description.
    jj(&agent_ws, &["describe", "-m", "agent current-workspace work"]);
    std::fs::write(agent_ws.join("wip.txt"), "uncommitted agent edits\n").unwrap();

    // Sanity: from the primary workspace the agent change reads as empty (its
    // edits were never snapshotted), so a `~ empty()` gate would have dropped it.
    let empty_view = jj_capture(
        &jig_repo,
        &[
            "log",
            "--no-graph",
            "-r",
            "description(substring:\"agent current-workspace work\")",
            "-T",
            "if(empty, \"EMPTY\", \"NONEMPTY\")",
        ],
    );
    assert_eq!(
        empty_view.trim(),
        "EMPTY",
        "agent change must read as empty from the primary workspace"
    );

    // Destroy without --force must be blocked: the described change is unmerged
    // work even though it reads as empty from here.
    let iso_home = root.path().join(".jig-jj-home");
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["destroy", "jj-otherws"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unmerged work"))
        .stderr(predicate::str::contains("agent current-workspace work"))
        .stderr(predicate::str::contains("To force destroy"));
    assert!(
        root.path().join("data/jj-otherws").exists(),
        "block must not delete anything"
    );

    // --force overrides and destroys the jig.
    jig_cmd(root.path(), mount.path())
        .args(["destroy", "jj-otherws", "--force"])
        .assert()
        .success();
    assert!(!root.path().join("data/jj-otherws").exists());
}

#[test]
fn test_jj_destroy_blocked_despite_hostile_immutable_heads() {
    // The destroy gate must be config-INDEPENDENT. destroy runs jj against the
    // host's config; a broad `immutable_heads()` would shrink `mutable()` to
    // nothing. The gate uses `::visible_heads()`, not `mutable()`, so
    // unbookmarked work is still found and destroy still blocks even when the
    // host config marks everything immutable. With a `mutable()`-based revset
    // this destroy would have *succeeded* and deleted the work.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-immutable", "--repo", &format!("{}:rw", source.display())])
        .assert()
        .success();
    let jig_repo = root.path().join("data/jj-immutable/repos/writable/jj-fixture-repo");

    // Committed, unbookmarked work.
    std::fs::write(jig_repo.join("wip.txt"), "unbookmarked work\n").unwrap();
    jj(&jig_repo, &["describe", "-m", "unbookmarked committed work"]);
    jj(&jig_repo, &["new"]);

    // Pre-write the jj config that jig's destroy subprocess will read, so
    // jig_cmd_jj_isolated does not overwrite it with the default. The
    // revset-alias form is the one that actually drives `mutable()` in jj 0.38.
    let iso_home = root.path().join(".jig-jj-home");
    std::fs::create_dir_all(&iso_home).unwrap();
    std::fs::write(
        iso_home.join("jj-config.toml"),
        "[user]\nname = \"Test\"\nemail = \"test@test.com\"\n\
         [revset-aliases]\n\"immutable_heads()\" = \"all()\"\n",
    )
    .unwrap();

    // Destroy without --force must still block on the unbookmarked work.
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["destroy", "jj-immutable"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unmerged work"));
    assert!(
        root.path().join("data/jj-immutable").exists(),
        "destroy must not delete work hidden behind a broad immutable_heads()"
    );
}

#[test]
fn test_jj_destroy_blocked_on_jjless_host_when_colocated() {
    // A jig is colocated (jj was available at create time) but destroy runs on a
    // host without jj (simulated via JIG_JJ_BIN pointing at a nonexistent
    // binary). The host cannot verify jj state, and `.jj/` is detectable without
    // the jj binary, so destroy must refuse rather than trust the git-only view
    // — which could be clean while unbookmarked/uncommitted jj work exists.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-nohost", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/jj-nohost/repos/writable/jj-fixture-repo");
    assert!(jig_repo.join(".jj").exists(), "jig copy is colocated");

    // Destroy with jj unavailable on this host (JIG_JJ_BIN seam, §9): blocked,
    // not silently allowed.
    jig_cmd_no_jj(root.path(), mount.path())
        .args(["destroy", "jj-nohost"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("jj changes cannot be verified"));
    assert!(root.path().join("data/jj-nohost").exists());

    // --force skips the check entirely and destroys the jig even with no jj.
    jig_cmd_no_jj(root.path(), mount.path())
        .args(["destroy", "jj-nohost", "--force"])
        .assert()
        .success();
    assert!(!root.path().join("data/jj-nohost").exists());
}

#[test]
fn test_jj_status_and_list_verbose_report_exact_progress() {
    // Covers Phase 6: `jig status` and `jig list --verbose` compute per-repo
    // jj progress (workspaces, revisions beyond trunk, changed files +
    // insertions/deletions) against a real colocated repo with a KNOWN amount
    // of work. We build a deterministic state and assert exact counts on the
    // JSON, structurally.
    //
    // Metric definitions under test (see src/commands/progress.rs):
    //  - workspaces:     `jj workspace list` line count.
    //  - revisions:      `mutable() ~ ::main ~ empty()` change count
    //                    (committed work beyond trunk, excluding empty `@`s).
    //  - changed_files:  `jj diff --summary -r <revset>` line count.
    //  - insertions/del: parsed from `jj diff --stat -r <revset>` summary line.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_jj_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "jj-status", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/jj-status/repos/writable/jj-fixture-repo");

    // Build a known jj state on top of trunk (`main`):
    //   commit 1: add feature.txt (2 lines)         → 1 file, +2
    //   commit 2: add second.txt (1 line)            → 1 file, +1
    // Two non-empty commits beyond `main`, neither folded into the `main`
    // bookmark, so revisions = 2 and changed_files = 2 (+3, -0).
    std::fs::write(jig_repo.join("feature.txt"), "line one\nline two\n").unwrap();
    jj(&jig_repo, &["describe", "-m", "feature commit"]);
    jj(&jig_repo, &["bookmark", "create", "feature", "-r", "@"]);
    jj(&jig_repo, &["new"]);
    std::fs::write(jig_repo.join("second.txt"), "only line\n").unwrap();
    jj(&jig_repo, &["describe", "-m", "second commit"]);
    jj(&jig_repo, &["new"]);

    // Add a second workspace (so workspaces = 2: default + agent1). Its empty
    // working-copy commit must NOT inflate `revisions` (the revset excludes
    // empty commits) — this is the >1 workspace AND >1 revision case.
    let workspaces = root.path().join("data/jj-status/workspaces");
    std::fs::create_dir_all(&workspaces).unwrap();
    jj(
        &jig_repo,
        &[
            "workspace",
            "add",
            "--name",
            "jj-fixture-repo-agent1",
            workspaces.join("jj-fixture-repo-agent1").to_str().unwrap(),
        ],
    );

    // jj progress queries must see the same hermetic config the fixture used.
    let iso_home = root.path().join(".jig-jj-home");

    // --- status --format json: exact progress for the writable repo. ---
    let out = jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["--format", "json", "status", "jj-status"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["name"], "jj-status");
    let repos = v["repos"].as_array().expect("repos array");
    assert_eq!(repos.len(), 1, "exactly one repo expected");
    assert_eq!(repos[0]["name"], "jj-fixture-repo");
    assert_eq!(repos[0]["writable"], true);
    assert_eq!(
        repos[0]["host_path"].as_str().unwrap(),
        jig_repo.display().to_string()
    );
    let prog = &repos[0]["progress"];
    assert!(prog.is_object(), "progress should be present for colocated repo");
    assert_eq!(prog["workspaces"], 2, "default + agent1");
    assert_eq!(prog["revisions"], 2, "two non-empty commits beyond trunk");
    assert_eq!(prog["changed_files"], 2, "feature.txt + second.txt");
    assert_eq!(prog["insertions"], 3, "2 + 1 inserted lines");
    assert_eq!(prog["deletions"], 0);

    // --- list --verbose --format json: same progress per writable repo. ---
    let out = jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["--format", "json", "list", "--verbose"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "list failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let jigs = v["jigs"].as_array().expect("jigs array");
    let entry = jigs
        .iter()
        .find(|j| j["name"] == "jj-status")
        .expect("jj-status jig present in list");
    let listed_repos = entry["repos"].as_array().expect("repos array");
    assert!(
        listed_repos.iter().any(|r| r == "jj-fixture-repo"),
        "repo should be listed for the jig"
    );
    let rp = entry["repo_progress"]
        .as_array()
        .expect("repo_progress array");
    assert_eq!(rp.len(), 1, "one writable repo");
    assert_eq!(rp[0]["name"], "jj-fixture-repo");
    let prog = &rp[0]["progress"];
    assert!(prog.is_object(), "progress present in verbose list");
    assert_eq!(prog["workspaces"], 2);
    assert_eq!(prog["revisions"], 2);
    assert_eq!(prog["changed_files"], 2);
    assert_eq!(prog["insertions"], 3);
    assert_eq!(prog["deletions"], 0);
}

#[test]
fn test_jj_progress_on_empty_source_reports_zero_not_unavailable() {
    // A jig created from an empty source is colocated but has an unborn `main`.
    // The progress revset uses `::present(main)`, so the query must succeed and
    // report 0 revisions — NOT degrade to `null` (which would mislabel a
    // colocated repo as un-colocated and log a spurious "main doesn't exist").
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_empty_fixture_repo(fixtures.path());
    let iso_home = root.path().join(".jig-jj-home");

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["create", "empty-prog", "--repo", &repo_spec])
        .assert()
        .success();

    // The jig copy must actually be colocated for this to be a meaningful test
    // (otherwise progress is null for the trivial "no .jj/" reason).
    let jig_repo = root
        .path()
        .join("data/empty-prog/repos/writable/fixture-repo");
    assert!(
        jig_repo.join(".jj").exists(),
        "jig copy of an empty source should still be jj-colocated"
    );

    let out = jig_cmd_jj_isolated(root.path(), mount.path(), &iso_home)
        .args(["--format", "json", "status", "empty-prog"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let prog = &v["repos"][0]["progress"];
    assert!(
        prog.is_object(),
        "progress must be reported (not null) for an empty colocated repo, got {prog}"
    );
    assert_eq!(prog["workspaces"], 1, "fresh colocated repo has one workspace");
    assert_eq!(prog["revisions"], 0, "no work beyond an unborn trunk");
    assert_eq!(prog["changed_files"], 0);
}

// ============================================================================
// No-jj tests (Phase 7): jig works correctly on a host with no jj installed
//
// jj is optional. On a host without jj, plain-git repos must still create,
// status, list --verbose, sync, fast-forward merge, and destroy correctly,
// with no jj-related error; jj-derived features (colocation, --verbose
// progress) degrade gracefully.
//
// Absence is simulated deterministically by setting `JIG_JJ_BIN` to a
// nonexistent path. This is the single seam every jj invocation routes through
// (see src/exec.rs `jj::jj_bin`), so the spawn fails with a real
// `io::ErrorKind::NotFound` — exactly what a missing `jj` binary produces —
// without relying on PATH filtering (jj and git share a profile bin dir in the
// nix sandbox, so filtering PATH would also hide git).
// ============================================================================

/// Absolute path used as the simulated-missing jj binary. It must not exist.
const NONEXISTENT_JJ: &str = "/nonexistent/jig-test-jj";

/// A `jig` command with `JIG_JJ_BIN` pointed at a nonexistent binary, so every
/// jj invocation it makes fails to spawn (NotFound) — the no-jj host case.
fn jig_cmd_no_jj(root: &Path, mount_dir: &Path) -> Command {
    let mut cmd = jig_cmd(root, mount_dir);
    cmd.env("JIG_JJ_BIN", NONEXISTENT_JJ);
    cmd
}

#[test]
fn test_no_jj_create_leaves_usable_plain_git_repo() {
    // create must succeed with jj absent and leave a usable plain-git repo:
    // colocation is skipped (no `.jj/`), git history is intact, no jj error.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd_no_jj(root.path(), mount.path())
        .args(["create", "nojj-create", "--repo", &repo_spec])
        .assert()
        .success()
        .stdout(predicate::str::contains("Created jig"));

    let jig_repo = root
        .path()
        .join("data/nojj-create/repos/writable/fixture-repo");
    assert!(jig_repo.exists(), "jig copy of the repo should exist");
    // Colocation was skipped: no `.jj/` directory was created.
    assert!(
        !jig_repo.join(".jj").exists(),
        "no .jj directory should be created when jj is absent"
    );
    // The repo is a usable git repo with the source's history.
    assert!(jig_repo.join(".git").exists(), "jig copy should be a git repo");
    assert!(
        !branch_oid(&jig_repo, "main").is_empty(),
        "jig copy should have a resolvable main branch"
    );
}

#[test]
fn test_no_jj_status_and_list_verbose_degrade() {
    // status and list --verbose succeed with jj absent; the Phase 6 progress
    // metrics degrade to null rather than erroring.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd_no_jj(root.path(), mount.path())
        .args(["create", "nojj-status", "--repo", &repo_spec])
        .assert()
        .success();

    // status --format json: succeeds, progress is null (degraded, not error).
    let out = jig_cmd_no_jj(root.path(), mount.path())
        .args(["--format", "json", "status", "nojj-status"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "status must succeed with jj absent: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let repos = v["repos"].as_array().expect("repos array");
    assert_eq!(repos.len(), 1);
    assert!(
        repos[0]["progress"].is_null(),
        "progress must be null with jj absent, got {}",
        repos[0]["progress"]
    );

    // list --verbose --format json: succeeds, repo_progress present with null.
    let out = jig_cmd_no_jj(root.path(), mount.path())
        .args(["--format", "json", "list", "--verbose"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "list --verbose must succeed with jj absent: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let jigs = v["jigs"].as_array().expect("jigs array");
    let entry = jigs
        .iter()
        .find(|j| j["name"] == "nojj-status")
        .expect("jig present");
    let rp = entry["repo_progress"].as_array().expect("repo_progress array");
    assert_eq!(rp.len(), 1);
    assert!(
        rp[0]["progress"].is_null(),
        "verbose progress must be null with jj absent"
    );
}

#[test]
fn test_no_jj_sync_advances_branch() {
    // sync (upstream advance) succeeds with jj absent: the post-sync
    // `jj git import` is skipped (NotFound) without erroring.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd_no_jj(root.path(), mount.path())
        .args(["create", "nojj-sync", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/nojj-sync/repos/writable/fixture-repo");
    let before_oid = branch_oid(&jig_repo, "main");

    let new_oid = add_commit(&source, "upstream.txt", "upstream\n", "upstream advance");
    assert_ne!(before_oid, new_oid);

    jig_cmd_no_jj(root.path(), mount.path())
        .args(["sync", "nojj-sync"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Synced"));

    assert_eq!(
        branch_oid(&jig_repo, "main"),
        new_oid,
        "jig main should match source after sync, jj absent"
    );
}

#[test]
fn test_no_jj_merge_fast_forwards_source() {
    // fast-forward merge succeeds with jj absent and advances the source ref.
    // The pre-merge `jj git export` is skipped (NotFound); git work in the jig
    // copy reaches the source through git alone.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd_no_jj(root.path(), mount.path())
        .args(["create", "nojj-merge", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root
        .path()
        .join("data/nojj-merge/repos/writable/fixture-repo");
    let source_before = branch_oid(&source, "main");

    // Agent authors work via plain git (no jj available).
    let jig_head = add_commit(&jig_repo, "agent.txt", "agent output\n", "agent work");

    jig_cmd_no_jj(root.path(), mount.path())
        .args(["merge", "nojj-merge"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Fast-forwarded"));

    let source_after = branch_oid(&source, "main");
    assert_ne!(source_before, source_after, "source main should advance");
    assert!(
        commit_reachable(&source, &jig_head, "main"),
        "jig commit must be reachable from source main after merge"
    );
}

#[test]
fn test_no_jj_destroy_succeeds() {
    // destroy succeeds with jj absent. The unmerged-work check must NOT block
    // merely because jj is unavailable: with no `.jj/` directory (colocation
    // was skipped at create), git_export short-circuits to Ok(false) before any
    // spawn, so `is_jj && !exported` is false and destroy is not wrongly
    // blocked. We test both the no-unmerged-work case (no --force) and --force.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());

    // Case 1: no unmerged work — destroy without --force succeeds.
    jig_cmd_no_jj(root.path(), mount.path())
        .args(["create", "nojj-destroy", "--repo", &repo_spec])
        .assert()
        .success();
    let jig_repo = root
        .path()
        .join("data/nojj-destroy/repos/writable/fixture-repo");
    assert!(
        !jig_repo.join(".jj").exists(),
        "no colocation expected with jj absent"
    );

    jig_cmd_no_jj(root.path(), mount.path())
        .args(["destroy", "nojj-destroy"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Destroyed"));
    assert!(!root.path().join("data/nojj-destroy").exists());
    assert!(!root.path().join("meta/nojj-destroy.toml").exists());

    // Case 2: with unmerged git work, destroy without --force is blocked by the
    // ordinary git-based unmerged-work check (not a jj error), and --force
    // overrides it — all with jj absent.
    jig_cmd_no_jj(root.path(), mount.path())
        .args(["create", "nojj-destroy2", "--repo", &repo_spec])
        .assert()
        .success();
    let jig_repo2 = root
        .path()
        .join("data/nojj-destroy2/repos/writable/fixture-repo");
    add_commit(&jig_repo2, "wip.txt", "unmerged\n", "unmerged work");

    jig_cmd_no_jj(root.path(), mount.path())
        .args(["destroy", "nojj-destroy2"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("unmerged work"));
    // The block is the git unmerged-work check, never a jj-export failure.
    assert!(root.path().join("data/nojj-destroy2").exists());

    jig_cmd_no_jj(root.path(), mount.path())
        .args(["destroy", "nojj-destroy2", "--force"])
        .assert()
        .success();
    assert!(!root.path().join("data/nojj-destroy2").exists());
}

#[test]
fn test_status_list_progress_degrades_on_plain_git_repo() {
    // Covers Phase 6 graceful degradation: a writable repo that is plain git
    // (no `.jj/` directory, i.e. not colocated) must report progress as
    // unavailable (`null`) and BOTH commands must still exit success.
    //
    // `jig create` runs `jj git init --colocate`, so to get a non-colocated
    // writable repo we create the jig, then remove the `.jj/` directory from
    // the jig copy to simulate a host without jj / a plain-git repo.
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();
    let fixtures = TempDir::new().unwrap();
    // A plain git fixture (no jj) keeps intent clear; the colocate still runs
    // during create, so we strip `.jj/` afterwards regardless.
    let source = create_fixture_repo(fixtures.path());

    let repo_spec = format!("{}:rw", source.display());
    jig_cmd(root.path(), mount.path())
        .args(["create", "plain", "--repo", &repo_spec])
        .assert()
        .success();

    let jig_repo = root.path().join("data/plain/repos/writable/fixture-repo");
    // Make the repo non-colocated.
    let jj_dir = jig_repo.join(".jj");
    if jj_dir.exists() {
        std::fs::remove_dir_all(&jj_dir).unwrap();
    }
    assert!(!jj_dir.exists(), "repo must not be colocated for this case");

    // status: succeeds, progress is null.
    let out = jig_cmd(root.path(), mount.path())
        .args(["--format", "json", "status", "plain"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "status must succeed on plain-git repo: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let repos = v["repos"].as_array().expect("repos array");
    assert_eq!(repos.len(), 1);
    assert!(
        repos[0]["progress"].is_null(),
        "progress must be null for a non-colocated repo, got {}",
        repos[0]["progress"]
    );

    // list --verbose: succeeds, repo_progress entry present with null progress.
    let out = jig_cmd(root.path(), mount.path())
        .args(["--format", "json", "list", "--verbose"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "list --verbose must succeed on plain-git repo: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let jigs = v["jigs"].as_array().expect("jigs array");
    let entry = jigs.iter().find(|j| j["name"] == "plain").expect("jig present");
    let rp = entry["repo_progress"].as_array().expect("repo_progress array");
    assert_eq!(rp.len(), 1);
    assert_eq!(rp[0]["name"], "fixture-repo");
    assert!(
        rp[0]["progress"].is_null(),
        "verbose progress must be null for a non-colocated repo"
    );
}
