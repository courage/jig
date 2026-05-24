//! Per-writable-repo progress summaries derived from `jj`.
//!
//! `jig status` and `jig list --verbose` report how much work a jig's writable
//! repos hold: how many jj workspaces exist, how many revisions an agent has
//! added beyond the initial/trunk state, and the diff of that work against
//! trunk (changed files, plus insertions/deletions for `status`). All of this
//! is derived live by shelling out to `jj` against the jig's colocated repo on
//! the host — no agent cooperation and no caching (see DESIGN "Listing and
//! monitoring jigs").
//!
//! # Metric definitions (deterministic, so tests can assert exact counts)
//!
//! The trunk bookmark is `main` (jig's default merge branch). All metrics are
//! computed relative to it.
//!
//! - **workspaces**: the number of jj workspaces, counted as the number of
//!   non-empty lines printed by `jj workspace list`. A fresh colocated repo has
//!   exactly one (`default`); each `jj workspace add` adds one.
//!
//! - **revisions**: the number of revisions the jig has added beyond trunk,
//!   defined by the revset `mutable() ~ ::main ~ empty()`. The three terms:
//!   `mutable()` selects commits jj considers mutable (excluding immutable/trunk
//!   history); `~ ::main` excludes everything in the ancestry of the `main`
//!   bookmark (the initial/trunk state); `~ empty()` excludes empty commits,
//!   which drops the per-workspace working-copy (`@`) placeholder commits jj
//!   keeps and that would otherwise make the count depend on how many
//!   workspaces exist. This counts *committed work* an agent has authored on top
//!   of trunk — exactly the progress signal the agent contract promises
//!   (uncommitted working-copy changes are intentionally invisible). Counted as
//!   the number of change ids printed one per line.
//!
//! - **changed_files / insertions / deletions**: the combined diff of that same
//!   revset against its base, via `jj diff -r 'mutable() ~ ::main ~ empty()'`.
//!   `changed_files` is the number of file lines from `jj diff --summary -r
//!   <revset>` (one line per changed path); `insertions`/`deletions` are parsed
//!   from the trailing summary line of `jj diff --stat -r <revset>` (`"N files
//!   changed, X insertions(+), Y deletions(-)"`; either stat clause is omitted
//!   by jj when zero). Using a revset rather than a `--from/--to` pair means we
//!   never have to pick a single head when work has diverged across workspaces.
//!
//! # Graceful degradation (critical — Phase 7 builds on this)
//!
//! Progress is *best-effort*. If the repo is not colocated (no `.jj/`
//! directory), or `jj` is unavailable, or any individual `jj` query fails, the
//! relevant computation returns `None` and the command still succeeds. A
//! missing or broken jj must never turn `status`/`list` into a hard error. This
//! mirrors the soft-result pattern of `exec::jj::git_export`.

use crate::exec;
use std::path::Path;

/// Revset selecting the committed work a jig has added beyond trunk: mutable,
/// non-empty commits that are not part of the ancestry of the `main` bookmark
/// (jig's default merge branch). See the module docs for the rationale behind
/// each term.
const WORK_REVSET: &str = "mutable() ~ ::main ~ empty()";

/// Per-repo progress metrics. `None` on any field-bearing query is surfaced by
/// returning `None` from [`compute`]; the individual fields are always present
/// once a `RepoProgress` is produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepoProgress {
    /// Number of jj workspaces (`jj workspace list`).
    pub workspaces: usize,
    /// Committed revisions beyond trunk (see [`WORK_REVSET`]).
    pub revisions: usize,
    /// Files changed by that work, against trunk.
    pub changed_files: usize,
    /// Total inserted lines across that work.
    pub insertions: usize,
    /// Total deleted lines across that work.
    pub deletions: usize,
}

/// Compute progress metrics for a writable repo at `repo`.
///
/// Returns `None` (cleanly, never an error) when:
/// - `repo` has no `.jj/` directory (not colocated / plain git), or
/// - `jj` is not installed / fails to spawn, or
/// - any of the underlying `jj` queries fails or returns unparseable output.
///
/// Callers treat `None` as "progress unavailable" and continue.
pub fn compute(repo: &Path) -> Option<RepoProgress> {
    // Not colocated → no jj progress to report. This is the common Phase-7
    // plain-git case and is not an error.
    if !repo.join(".jj").exists() {
        tracing::debug!(repo = %repo.display(), "no .jj directory; skipping jj progress");
        return None;
    }

    let workspaces = count_workspaces(repo)?;
    let revisions = count_revisions(repo)?;
    let (changed_files, insertions, deletions) = diff_stats(repo)?;

    Some(RepoProgress {
        workspaces,
        revisions,
        changed_files,
        insertions,
        deletions,
    })
}

/// Run a `jj` query, returning its stdout on success or `None` on any failure
/// (spawn error, non-zero exit, …). Mirrors the soft-result handling in
/// `exec::jj::git_export`: a broken/absent jj is logged, not fatal.
fn jj_query(repo: &Path, args: &[&str]) -> Option<String> {
    match exec::run(&exec::jj::jj_bin(), args, Some(repo)) {
        Ok(output) => Some(String::from_utf8_lossy(&output.stdout).to_string()),
        Err(e) => {
            tracing::warn!(repo = %repo.display(), ?args, error = %e, "jj progress query failed; reporting progress as unavailable");
            None
        }
    }
}

/// `jj workspace list` → one line per workspace.
fn count_workspaces(repo: &Path) -> Option<usize> {
    let out = jj_query(repo, &["workspace", "list"])?;
    Some(out.lines().filter(|l| !l.trim().is_empty()).count())
}

/// Count change ids in [`WORK_REVSET`] (committed work beyond trunk). We print
/// the change id one per line and count non-empty lines; using a literal
/// template avoids depending on jj's default log formatting.
fn count_revisions(repo: &Path) -> Option<usize> {
    let out = jj_query(
        repo,
        &[
            "log",
            "--no-graph",
            "-r",
            WORK_REVSET,
            "-T",
            "change_id ++ \"\\n\"",
        ],
    )?;
    Some(out.lines().filter(|l| !l.trim().is_empty()).count())
}

/// Combined diff of [`WORK_REVSET`] against trunk: changed-file count from
/// `--summary`, insertions/deletions from the `--stat` summary line.
fn diff_stats(repo: &Path) -> Option<(usize, usize, usize)> {
    let summary = jj_query(repo, &["diff", "--summary", "-r", WORK_REVSET])?;
    let changed_files = summary.lines().filter(|l| !l.trim().is_empty()).count();

    let stat = jj_query(repo, &["diff", "--stat", "-r", WORK_REVSET])?;
    let (insertions, deletions) = parse_stat_summary(&stat);

    Some((changed_files, insertions, deletions))
}

/// Parse insertions/deletions from the trailing summary line of
/// `jj diff --stat`, e.g. `"2 files changed, 3 insertions(+), 1 deletion(-)"`.
/// jj omits a clause when its count is zero (and uses singular/plural forms),
/// so we scan for the integer immediately preceding an `insertion`/`deletion`
/// token rather than assuming a fixed shape. Returns `(0, 0)` if no summary
/// line is present (e.g. an empty diff).
fn parse_stat_summary(stat: &str) -> (usize, usize) {
    let summary_line = stat
        .lines()
        .rev()
        .find(|l| l.contains("file") && l.contains("changed"));
    let Some(line) = summary_line else {
        return (0, 0);
    };

    let mut insertions = 0;
    let mut deletions = 0;
    let tokens: Vec<&str> = line.split_whitespace().collect();
    for (i, tok) in tokens.iter().enumerate() {
        if tok.starts_with("insertion") {
            if let Some(n) = tokens.get(i.wrapping_sub(1)).and_then(|t| t.parse().ok()) {
                insertions = n;
            }
        } else if tok.starts_with("deletion") {
            if let Some(n) = tokens.get(i.wrapping_sub(1)).and_then(|t| t.parse().ok()) {
                deletions = n;
            }
        }
    }
    (insertions, deletions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_stat_full() {
        assert_eq!(
            parse_stat_summary("foo | 1 +\n2 files changed, 3 insertions(+), 1 deletion(-)"),
            (3, 1)
        );
    }

    #[test]
    fn parse_stat_only_insertions() {
        // jj omits the deletions clause when zero.
        assert_eq!(
            parse_stat_summary("2 files changed, 2 insertions(+)"),
            (2, 0)
        );
    }

    #[test]
    fn parse_stat_only_deletions() {
        assert_eq!(
            parse_stat_summary("1 file changed, 4 deletions(-)"),
            (0, 4)
        );
    }

    #[test]
    fn parse_stat_singular_forms() {
        assert_eq!(
            parse_stat_summary("1 file changed, 1 insertion(+), 1 deletion(-)"),
            (1, 1)
        );
    }

    #[test]
    fn parse_stat_empty() {
        assert_eq!(parse_stat_summary("0 files changed, 0 insertions(+), 0 deletions(-)"), (0, 0));
        assert_eq!(parse_stat_summary(""), (0, 0));
    }

    #[test]
    fn compute_returns_none_without_jj_dir() {
        let dir = tempfile::TempDir::new().unwrap();
        assert_eq!(compute(dir.path()), None);
    }
}
