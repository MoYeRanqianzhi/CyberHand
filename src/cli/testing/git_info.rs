//! Read optional report metadata from the local checkout. Tests see
//! plain data only. No remote, credential helper or Git process is used.
use super::web_server::Environment;
use crate::{agent::files, config::FileAccess};
use anyhow::{Context, Result, ensure};
use git2::{Commit, Diff, DiffFormat, DiffOptions, Repository};
use serde_json::{Value, json};
use std::{
    io::Read,
    path::{Path, PathBuf},
};

/// Keep change detection and report diffs in the same directory scope
/// even when the selected configuration is nested in a monorepo.
pub(super) fn worktree(root: &Path) -> Result<(Repository, PathBuf)> {
    let repository = Repository::discover(root)?;
    let workdir = repository
        .workdir()
        .context("expected a Git working tree")?
        .canonicalize()?;
    let prefix = root
        .strip_prefix(workdir)
        .context("test directory outside Git working tree")?
        .to_owned();
    Ok((repository, prefix))
}

fn pull_request(root: &Path, env: &Environment) -> Option<Value> {
    // An environment variable grants its value, not the file it names.
    // Read an event only when it is a permitted workspace input.
    let (_, file) =
        files::browser_input(root, FileAccess::Workspace, env.get("GITHUB_EVENT_PATH")?).ok()?;
    let mut event: Value = serde_json::from_reader(file.take(1 << 20)).ok()?;
    let pr = event.get_mut("pull_request")?.take();
    pr.is_object().then_some(pr)
}

fn continuous_integration(root: &Path, env: &Environment) -> Option<Value> {
    let get = |name: &str| {
        env.get(name)
            .map(String::as_str)
            .filter(|s| !s.is_empty() && s.len() <= 4096)
    };
    let mut data = if get("GITHUB_ACTIONS").is_some() {
        let mut result = json!({"commitHash":get("GITHUB_SHA")});
        if let (Some(server), Some(repo)) = (get("GITHUB_SERVER_URL"), get("GITHUB_REPOSITORY")) {
            let base = format!("{}/{repo}", server.trim_end_matches('/'));
            if let Some(hash) = get("GITHUB_SHA") {
                result["commitHref"] = json!(format!("{base}/commit/{hash}"))
            }
            if let Some(run) = get("GITHUB_RUN_ID") {
                result["buildHref"] = json!(format!("{base}/actions/runs/{run}"))
            }
            if let Some(pr) = pull_request(root, env)
                && let Some(number) = pr["number"].as_u64()
            {
                result["prHref"] = json!(format!("{base}/pull/{number}"));
                result["prTitle"] = json!(pr["title"].as_str().filter(|s| s.len() <= 4096));
                result["prBaseHash"] = json!(pr["base"]["sha"].as_str().filter(|s| s.len() == 40));
            }
        }
        result
    } else if get("GITLAB_CI").is_some() {
        let url = get("CI_PROJECT_URL")
            .zip(get("CI_COMMIT_SHA"))
            .map(|(root, sha)| format!("{root}/-/commit/{sha}"));
        json!({"commitHash":get("CI_COMMIT_SHA"),"branch":get("CI_COMMIT_REF_NAME"),"buildHref":get("CI_JOB_URL"),
            "commitHref":url,"prBaseHash":get("CI_MERGE_REQUEST_DIFF_BASE_SHA")})
    } else if get("JENKINS_URL").is_some() && get("BUILD_URL").is_some() {
        json!({"commitHref":get("BUILD_URL"),"commitHash":get("GIT_COMMIT"),"branch":get("GIT_BRANCH")})
    } else {
        return None;
    };
    data.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    Some(data)
}

fn short(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit.min(text.len()))]
}

fn signature(who: git2::Signature<'_>) -> Value {
    json!({"name":short(who.name().unwrap_or_default(),1024),"email":short(who.email().unwrap_or_default(),1024),
        "time":who.when().seconds().saturating_mul(1000)})
}

fn patch(diff: Diff<'_>, prefix: &Path) -> Result<String> {
    // Stop the diff visitor at the byte limit, including for one
    // very long generated line. Never collect an unbounded patch.
    const LIMIT: usize = 100_000;
    let mut bytes = Vec::new();
    let result = diff.print(DiffFormat::Patch, |delta, _, line| {
        if [delta.old_file(), delta.new_file()]
            .iter()
            .any(|f| f.path().is_none_or(|p| !p.starts_with(prefix)))
        {
            return true;
        }
        let origin = line.origin();
        if matches!(origin, '+' | '-' | ' ') {
            bytes.push(origin as u8)
        }
        let text = line.content();
        bytes.extend_from_slice(&text[..text.len().min(LIMIT - bytes.len())]);
        bytes.len() < LIMIT
    });
    if bytes.len() < LIMIT {
        result?
    }
    Ok(short(&String::from_utf8_lossy(&bytes), LIMIT)
        .trim_end()
        .to_owned())
}

fn changes(
    repo: &Repository,
    commit: &Commit<'_>,
    prefix: &Path,
    ci: Option<&Value>,
) -> Result<String> {
    let mut options = DiffOptions::new();
    options
        .ignore_submodules(true)
        .disable_pathspec_match(true)
        .max_size(4 << 20);
    if !prefix.as_os_str().is_empty() {
        options.pathspec(prefix)?;
    }
    if let Some(ci) = ci {
        // A shallow checkout may not contain the base. In that case
        // omit the patch rather than fetching or diffing unrelated work.
        let Some(hash) = ci["prBaseHash"].as_str().filter(|s| s.len() == 40) else {
            return Ok(String::new());
        };
        let base = repo.find_commit(git2::Oid::from_str(hash)?)?.tree()?;
        return patch(
            repo.diff_tree_to_tree(Some(&base), Some(&commit.tree()?), Some(&mut options))?,
            prefix,
        );
    }
    let dirty = patch(
        repo.diff_index_to_workdir(None, Some(&mut options))?,
        prefix,
    )?;
    if !dirty.is_empty() {
        return Ok(dirty);
    }
    let parent = commit.parent(0)?.tree()?;
    patch(
        repo.diff_tree_to_workdir_with_index(Some(&parent), Some(&mut options))?,
        prefix,
    )
}

/// Optional report fields share the hook argument budget with the
/// resolved configuration and environment. Account for JSON escapes
/// before publishing a patch, keeping every consumer on the same text.
fn bounded_patch(text: &str, mut remaining: usize) -> &str {
    for (i, ch) in text.char_indices() {
        let size = match ch {
            '"' | '\\' | '\n' | '\r' | '\t' | '\u{8}' | '\u{c}' => 2,
            '\0'..='\u{1f}' => 6,
            _ => ch.len_utf8(),
        };
        if size > remaining {
            return &text[..i];
        }
        remaining -= size;
    }
    text
}

pub(super) fn capture(
    root: &Path,
    config: &mut Value,
    env: &Environment,
    allowed: bool,
) -> Result<()> {
    // A configuration can request these fields but cannot grant itself
    // access to repository history, personal identities or event files.
    let ci = allowed.then(|| continuous_integration(root, env)).flatten();
    let settings = &config["captureGitInfo"];
    ensure!(
        settings.is_null() || settings.is_object(),
        "expected captureGitInfo options"
    );
    let enabled = |key: &str| {
        settings.get(key).map_or(Ok(ci.is_some()), |v| {
            v.as_bool()
                .with_context(|| format!("expected boolean captureGitInfo.{key}"))
        })
    };
    let (with_commit, with_diff) = (enabled("commit")?, enabled("diff")?);
    ensure!(config["metadata"].is_object(), "expected a metadata object");
    if !allowed {
        return Ok(());
    }
    let mut remaining = crate::script::SOURCE_BYTES
        .saturating_sub(config.to_string().len() + serde_json::to_vec(env)?.len() + 128);
    let metadata = &mut config["metadata"];
    if let Some(data) = &ci
        && metadata["ci"].is_null()
        && let Some(rest) = remaining.checked_sub(data.to_string().len())
    {
        remaining = rest;
        metadata["ci"] = data.clone()
    }
    if !with_commit && !with_diff {
        return Ok(());
    }
    // Exported sources and repositories without commits remain usable.
    let Ok((repo, prefix)) = worktree(root) else {
        return Ok(());
    };
    let Ok(head) = repo.head() else { return Ok(()) };
    let Ok(commit) = head.peel_to_commit() else {
        return Ok(());
    };
    if with_commit {
        let hash = commit.id().to_string();
        let body = short(commit.message().unwrap_or_default(), 8192);
        let abbreviation = commit.as_object().short_id().ok();
        let summary = commit.summary().ok().flatten().unwrap_or_default();
        let data = json!({
            "hash":hash,"shortHash":abbreviation.as_ref().and_then(|s|s.as_str().ok()).unwrap_or(&hash[..7]),
            "branch":short(head.shorthand().unwrap_or("HEAD"),1024),
            "subject":short(summary,8192),"body":body,
            "author":signature(commit.author()),"committer":signature(commit.committer())
        });
        if let Some(rest) = remaining.checked_sub(data.to_string().len()) {
            remaining = rest;
            metadata["gitCommit"] = data;
        }
    }
    if with_diff
        && remaining > 0
        && let Ok(diff) = changes(&repo, &commit, &prefix, ci.as_ref())
    {
        let text = bounded_patch(&diff, remaining);
        if !text.is_empty() {
            metadata["gitDiff"] = json!(text);
        }
    }
    Ok(())
}
