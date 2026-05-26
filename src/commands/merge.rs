use crate::cli::OutputFormat;
use crate::commands::helpers;
use crate::commands::CommandOutput;
use crate::config::Config;
use crate::error::JigError;
use crate::types::JigPaths;
use chrono::Utc;
use std::path::PathBuf;

struct MergeOutput {
    jig: String,
    repo: String,
    dry_run: bool,
    summary: String,
    /// Advisory warning about committed work on no bookmark, which merge cannot
    /// carry out. `None` when everything committed is bookmarked (or jj is
    /// unavailable to check).
    warning: Option<String>,
}

impl CommandOutput for MergeOutput {
    fn print_human(&self) {
        if self.dry_run {
            println!("Dry run — merge from jig \"{}\" repo \"{}\":", self.jig, self.repo);
        } else {
            println!("Merged from jig \"{}\" repo \"{}\":", self.jig, self.repo);
        }
        println!("{}", self.summary);
        if let Some(warning) = &self.warning {
            eprintln!("\n{warning}");
        }
    }

    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "jig": self.jig,
            "repo": self.repo,
            "dry_run": self.dry_run,
            "summary": self.summary,
            "warning": self.warning,
        })
    }
}

pub fn run(
    config: &Config,
    name: &str,
    repo_flag: Option<&str>,
    branch: &str,
    dry_run: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // Acquire the single global lock for the whole operation.
    helpers::with_global_lock(config, || {
        merge_locked(config, name, repo_flag, branch, dry_run, format)
    })
}

fn merge_locked(
    config: &Config,
    name: &str,
    repo_flag: Option<&str>,
    branch: &str,
    dry_run: bool,
    format: &OutputFormat,
) -> Result<(), JigError> {
    // 1. Read meta
    let mut meta = helpers::read_meta(&config.root, name)?;

    // 2. Resolve repo
    let repo = helpers::resolve_writable_repo(&meta, repo_flag, "merge")?;

    // 3. Validate source path exists
    let source_path = PathBuf::from(&repo.source);
    if !source_path.exists() {
        return Err(JigError::Command {
            context: format!("merge from jig \"{}\"", name),
            detail: format!("Source repo no longer exists at: {}", repo.source),
        });
    }

    // 4. Export jj bookmarks to git refs (no-op for pure-git repos)
    let paths = JigPaths::new(&config.root, name);
    let jig_repo_path = paths.repos_writable.join(&repo.name);

    let jj_available = crate::exec::jj::git_export(&jig_repo_path)?;
    if jj_available {
        tracing::info!(jig = name, repo = %repo.name, "exported jj bookmarks to git");
    }

    // 5. Set up temp remote in source repo, run merge, clean up
    let summary = helpers::with_temp_remote(
        &source_path,
        &jig_repo_path.to_string_lossy(),
        &format!("jig-merge-{name}"),
        |remote| do_merge(name, &source_path, &jig_repo_path, remote, branch, dry_run),
    )?;

    // Warn about committed work that is on no bookmark: merge only fast-forwards
    // a bookmark, so anonymous commits are silently left behind. This is the
    // exact "I committed in jj but forgot to advance a bookmark, so merge did
    // nothing" trap — surface it instead of letting it pass unnoticed. Advisory
    // only: a failed check degrades to no warning and never fails the merge.
    let warning = if jj_available {
        anonymous_work_warning(&jig_repo_path, branch)
    } else {
        None
    };

    // Update metadata
    if !dry_run {
        meta.jig.last_merged = Some(Utc::now());
        helpers::write_meta(&config.root, name, &meta)?;
    }

    tracing::info!(
        jig = name,
        repo = %repo.name,
        dry_run,
        "merge completed"
    );

    let output = MergeOutput {
        jig: name.to_string(),
        repo: repo.name.clone(),
        dry_run,
        summary,
        warning,
    };
    output.print(format);
    Ok(())
}

/// Build the advisory warning for committed jj work on no bookmark, or `None`
/// when there is none. Best-effort: a failed jj query is logged and treated as
/// "no warning" so it can never fail an otherwise-successful merge.
fn anonymous_work_warning(jig_repo_path: &std::path::Path, branch: &str) -> Option<String> {
    let anonymous = match crate::exec::jj::log_anonymous(jig_repo_path) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(error = %e, "could not check for unbookmarked jj work");
            return None;
        }
    };
    if anonymous.is_empty() {
        return None;
    }

    let count = anonymous.lines().count();
    let listed: Vec<_> = anonymous.lines().map(|l| format!("    {l}")).collect();
    // The first anonymous change is a concrete example for the `jj bookmark set`
    // hint; fall back to `@` if we cannot parse a change id out.
    let example_rev = anonymous
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().next())
        .unwrap_or("@");
    let (noun, verb) = if count == 1 {
        ("change is", "was")
    } else {
        ("changes are", "were")
    };
    Some(format!(
        "Warning: {count} committed {noun} on no bookmark and {verb} not merged:\n\
         {}\n\
         jig merge fetches the jig's bookmarks (git branches); work on no bookmark has no \
         branch to fetch, so it is left behind. Bookmark it and re-run merge to include it, \
         e.g.:\n    \
         jj bookmark set {branch} -r {example_rev}",
        listed.join("\n"),
    ))
}

fn do_merge(
    jig_name: &str,
    source_path: &std::path::Path,
    jig_repo_path: &std::path::Path,
    temp_remote: &str,
    branch: &str,
    dry_run: bool,
) -> Result<String, JigError> {
    // Fetch from jig copy into source repo
    crate::exec::git::fetch_remote(source_path, temp_remote)?;

    // Resolve the tip of the requested branch as fetched from the jig copy.
    let fetch_head = resolve_fetched_branch(source_path, temp_remote, branch, jig_name)?;

    // The source branch may not exist yet — e.g. an empty source repo where
    // `main` is unborn, so `refs/heads/<branch>` resolves to nothing. The
    // ancestry checks below compare against this ref, and a missing ref makes
    // `git merge-base --is-ancestor` fail for *both* directions, which would
    // otherwise be misread as divergence. An unborn branch is an ancestor of
    // everything, so this is just a degenerate fast-forward: create the branch
    // at the fetched head.
    let source_branch_ref = format!("refs/heads/{branch}");
    if crate::exec::git::rev_parse(source_path, &source_branch_ref).is_err() {
        let commits = crate::exec::git::log_oneline(source_path, &fetch_head).unwrap_or_default();
        if dry_run {
            return Ok(format!(
                "Would create {branch} at {} (source has no {branch} yet). \
                 Commits to be merged:\n{commits}",
                &fetch_head[..12.min(fetch_head.len())]
            ));
        }
        crate::exec::git::update_ref(source_path, &source_branch_ref, &fetch_head)?;
        return Ok(format!(
            "Created {branch} at {} (source had no {branch} yet). Commits merged:\n{commits}",
            &fetch_head[..12.min(fetch_head.len())]
        ));
    }

    // Classify the relationship between the source branch and the fetched head:
    //   - fetched head is an ancestor of (or equal to) the source branch
    //     => the source already contains the jig's work; nothing to merge.
    //   - source branch is a *strict* ancestor of the fetched head
    //     => fast-forward; there are new commits to merge.
    //   - neither => the histories have genuinely diverged.
    // Checking "already merged" first is what stops a re-merge (or a merge after
    // the source has moved on past this jig) from being misread as divergence.
    if crate::exec::git::is_ancestor(source_path, &fetch_head, branch)? {
        // Same wording for dry run and real: there is genuinely nothing to do,
        // and no ref is touched in either mode.
        return Ok(format!(
            "Already up to date — {branch} already contains this jig's work. \
             No new commits to merge."
        ));
    }

    if crate::exec::git::is_ancestor(source_path, branch, &fetch_head)? {
        // Fast-forward: there are new commits on top of the source branch.
        let range = format!("{branch}..{fetch_head}");
        let commits = crate::exec::git::log_oneline(source_path, &range).unwrap_or_default();
        if dry_run {
            return Ok(format!(
                "Would fast-forward {branch}. Commits to be merged:\n{commits}"
            ));
        }
        let refname = format!("refs/heads/{branch}");
        crate::exec::git::update_ref(source_path, &refname, &fetch_head)?;
        return Ok(format!(
            "Fast-forwarded {branch} to {}. Commits merged:\n{commits}",
            &fetch_head[..12.min(fetch_head.len())]
        ));
    }

    // Genuinely diverged: each side has commits the other lacks.
    if dry_run {
        return Ok(format!(
            "Diverged — would not merge.\n\
             {branch} has diverged from the jig copy and cannot be fast-forwarded."
        ));
    }
    // jig merge is fast-forward-only, so we refuse and hand the user the
    // information needed to resolve it manually.
    Err(JigError::Command {
        context: format!("merge from jig \"{jig_name}\""),
        detail: format!(
            "Cannot fast-forward {branch}: history has diverged between the source \
             repo and the jig copy.\n\
             jig merge only fast-forwards; it will not rebase or create a merge commit.\n\
             To resolve, either:\n  \
             - run `jig sync {jig_name} [--repo <repo>]` to pull the source's commits \
             into the jig, rebase inside the VM, then retry `jig merge`; or\n  \
             - merge manually between the two repos:\n    \
             jig copy:   {}\n    \
             source repo: {}",
            jig_repo_path.display(),
            source_path.display(),
        ),
    })
}

/// Resolve the commit that `branch` points to in the just-fetched remote
/// (`<remote>/<branch>`).
///
/// We resolve the *requested branch* rather than `<remote>/HEAD` or
/// `FETCH_HEAD`. A colocated jig copy's git HEAD is detached at the working-copy
/// commit, and `git fetch` populates `refs/remotes/<remote>/HEAD` to whichever
/// branch shares that tip — so resolving HEAD could fast-forward `branch` to a
/// *different* bookmark's commit. Targeting `<remote>/<branch>` makes merge
/// advance exactly the branch the caller asked for.
///
/// If the jig copy has no such branch, the work to merge was never put on a
/// `<branch>` bookmark; we say so rather than silently merging some other ref.
fn resolve_fetched_branch(
    source_path: &std::path::Path,
    temp_remote: &str,
    branch: &str,
    jig_name: &str,
) -> Result<String, JigError> {
    let remote_ref = format!("{temp_remote}/{branch}");
    crate::exec::git::rev_parse(source_path, &remote_ref).map_err(|_| JigError::Command {
        context: format!("merge from jig \"{jig_name}\""),
        detail: format!(
            "The jig copy has no branch \"{branch}\" to merge.\n\
             Bookmark the work in the jig (jj bookmark set {branch} -r <rev>) and retry, \
             or pass --branch <name> to merge a different bookmark."
        ),
    })
}
