use assert_cmd::Command;
use predicates::prelude::*;
use tempfile::TempDir;

fn bench_cmd(root: &std::path::Path, mount_dir: &std::path::Path) -> Command {
    let mut cmd = Command::cargo_bin("bench").unwrap();
    cmd.arg("--root")
        .arg(root)
        .arg("--mount-dir")
        .arg(mount_dir);
    cmd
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
fn test_create_missing_repo_flag() {
    let root = TempDir::new().unwrap();
    let mount = TempDir::new().unwrap();

    bench_cmd(root.path(), mount.path())
        .args(["create", "mybench"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("--repo"));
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
