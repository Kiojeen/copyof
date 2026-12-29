//! Compares git histories without running anything a repository brings with it.
use crate::disk;
use anyhow::{Result, bail};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let mut c = Command::new("git");
    for name in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES", "GIT_COMMON_DIR", "GIT_NAMESPACE", "GIT_CONFIG_PARAMETERS", "GIT_CONFIG_COUNT", "GIT_TRACE"] {
        c.env_remove(name);
    }
    #[cfg(windows)]
    {
        // Without a console of its own, or the window version would flash one for every call.
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 /* CREATE_NO_WINDOW */);
        c.args(["-c", "core.longPaths=true"]);
    }
    let out = c
        .envs([("GIT_OPTIONAL_LOCKS", "0"), ("GIT_NO_LAZY_FETCH", "1"), ("GIT_NO_REPLACE_OBJECTS", "1"), ("GIT_TERMINAL_PROMPT", "0"), ("LC_ALL", "C")])
        .args(["--no-pager", "-c", "core.fsmonitor=false", "-c", "core.hooksPath=/dev/null", "-c", "core.commitGraph=false"])
        .arg("--git-dir")
        // Git does not know paths that start with `\\?\`.
        .arg(disk::plain(&dir.join(".git")))
        .args(args)
        .stdin(Stdio::null())
        .output()?;
    if !out.status.success() {
        bail!("git {}: {}", args[0], String::from_utf8_lossy(&out.stderr).lines().next().unwrap_or("failed"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

pub struct History {
    commits: HashSet<String>,
    /// Commits only the reflog still knows, such as those left behind by an amend.
    left_behind: HashSet<String>,
    stashes: Vec<String>,
    refs: BTreeMap<String, String>,
    staged: Vec<String>,
}

pub fn read(dir: &Path) -> Result<History> {
    let refs: BTreeMap<String, String> = git(dir, &["for-each-ref", "--format=%(objectname) %(refname)"])?
        .lines()
        .filter_map(|l| l.split_once(' ').map(|(id, name)| (name.to_string(), id.to_string())))
        .collect();
    let head = git(dir, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"]).ok().map(|h| h.trim().to_string());
    let stashes: Vec<String> = match refs.contains_key("refs/stash") {
        // Older stashes are only in the reflog of refs/stash.
        true => {
            let mut all: Vec<String> = git(dir, &["rev-list", "--walk-reflogs", "refs/stash"])?.lines().map(String::from).collect();
            all.push(refs["refs/stash"].clone());
            all.sort();
            all.dedup();
            all
        }
        false => Vec::new(),
    };
    let set = |text: String| text.lines().map(String::from).collect::<HashSet<_>>();
    let mut args = vec!["rev-list", "--all"];
    args.extend(head.as_deref());
    args.extend(stashes.iter().map(String::as_str));
    let commits = set(git(dir, &args)?);
    args.insert(1, "--reflog");
    let left_behind = set(git(dir, &args)?).difference(&commits).cloned().collect();
    let staged = match &head {
        Some(_) => git(dir, &["diff-index", "--cached", "--raw", "--no-abbrev", "--no-renames", "--no-ext-diff", "HEAD"])?,
        None => git(dir, &["ls-files", "--stage"])?,
    };
    Ok(History { commits, left_behind, stashes, refs, staged: staged.lines().map(String::from).collect() })
}

/// What is lost when only `other` stays. The first list matters, the second is good to know.
pub fn missing(mine: &History, other: &History) -> (Vec<String>, Vec<String>) {
    let (mut lost, mut note) = (Vec::new(), Vec::new());
    let known = |c: &String| other.commits.contains(c);
    let stashes = mine.stashes.iter().filter(|s| !known(s)).count();
    if stashes > 0 {
        lost.push(format!("{stashes} git stash(es) only here"));
    }
    let inside_stash: HashSet<&String> = mine.stashes.iter().filter(|s| !known(s)).collect();
    let commits = mine.commits.iter().filter(|c| !known(c) && !inside_stash.contains(c)).count();
    if commits > 0 {
        lost.push(format!("{commits} git commit(s) only here"));
    }
    for (name, id) in &mine.refs {
        if name == "refs/stash" || name.starts_with("refs/remotes/") {
            continue;
        }
        let short = name.trim_start_matches("refs/heads/").trim_start_matches("refs/");
        match other.refs.get(name) {
            None => lost.push(format!("git branch or tag \"{short}\" is only here by name")),
            // A branch may have moved on. A tag, or anything that is not a commit, has to be the same.
            Some(there) if there != id && !known(id) => lost.push(format!("git \"{short}\" points to something the other does not have")),
            _ => {}
        }
    }
    let staged = mine.staged.iter().filter(|s| !other.staged.contains(s)).count();
    if staged > 0 {
        lost.push(format!("{staged} file(s) staged in git but not committed"));
    }
    let old = mine.left_behind.iter().filter(|c| !known(c) && !other.left_behind.contains(*c)).count();
    if old > 0 {
        note.push(format!("{old} abandoned git commit(s), from an amend or reset, only here"));
    }
    (lost, note)
}

/// Things kept inside `.git` that are not commits.
pub fn extras(dir: &Path, other: Option<&Path>) -> Vec<String> {
    let mut out = Vec::new();
    let git = dir.join(".git");
    let filled = |p: &str| fs::read_dir(git.join(p)).is_ok_and(|mut d| d.next().is_some());
    if filled("modules") {
        out.push("histories of git submodules, not checked".into());
    }
    if filled("lfs/objects") {
        out.push("git LFS files, not checked".into());
    }
    if filled("worktrees") {
        out.push("other working folders use this git history (git worktree)".into());
    }
    for state in ["MERGE_HEAD", "rebase-merge", "rebase-apply", "CHERRY_PICK_HEAD"] {
        if git.join(state).exists() {
            out.push("an unfinished git merge or rebase".into());
        }
    }
    for hook in fs::read_dir(git.join("hooks")).into_iter().flatten().flatten() {
        let name = hook.file_name();
        if name.to_string_lossy().ends_with(".sample") {
            continue;
        }
        let same = other.is_some_and(|o| match (fs::read(hook.path()), fs::read(o.join(".git/hooks").join(&name))) {
            (Ok(a), Ok(b)) => a == b,
            _ => false,
        });
        if !same {
            out.push(format!("git hook \"{}\"", name.to_string_lossy()));
        }
    }
    out
}

/// The real git folder when `.git` is a file, as in worktrees and submodules.
pub fn link(dir: &Path) -> Option<PathBuf> {
    let text = fs::read_to_string(dir.join(".git")).ok()?;
    let to = dir.join(text.strip_prefix("gitdir:")?.trim());
    Some(fs::canonicalize(&to).unwrap_or(to))
}

/// Other object stores this repository cannot live without (`git clone --shared`).
pub fn borrows(dir: &Path) -> Vec<PathBuf> {
    let objects = dir.join(".git/objects");
    fs::read_to_string(objects.join("info/alternates"))
        .unwrap_or_default()
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| fs::canonicalize(objects.join(l)).unwrap_or_else(|_| objects.join(l)))
        .collect()
}
