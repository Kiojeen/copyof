//! Duplicate files in chosen places or in the whole system.
//! Built for millions of files: a name is stored once, and a full path is put together only when it is needed.
use crate::disk::{self, Id, Stat, System};
use crate::same::{self, Lost, Watch};
use crate::text;
use crate::tree::{BUILD_MARKS, is_build_name};
use anyhow::{Context, Result, bail};
use rayon::prelude::*;
use serde::{Serialize, Serializer};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering::Relaxed;

#[derive(Clone, Default, Debug)]
pub struct Options {
    pub places: Vec<PathBuf>,
    /// Every local drive. `places` is not used then.
    pub whole: bool,
    /// Smaller files are ignored. Empty files always are.
    pub min: u64,
    /// A path, or a name that may hold `*` and `?`.
    pub exclude: Vec<String>,
    /// Also look where the system and installers keep their files, and in the trash.
    pub system: bool,
    /// Also look in build folders and `.git`.
    pub build: bool,
}

/// Why something was not looked at.
#[derive(Serialize, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Why {
    Unreadable,
    Changed,
    Cloud,
    Drive,
    Mount,
    System,
    Trash,
    Build,
    Git,
    Excluded,
    Link,
    SameFolder,
    Special,
}
impl Why {
    pub fn label(self) -> &'static str {
        match self {
            Why::Unreadable => "could not be read",
            Why::Changed => "changed during the search",
            Why::Cloud => "only in the cloud, reading would download it",
            Why::Drive => "drives that are not local disks, name them to include them",
            Why::Mount => "other file systems, name them to include them",
            Why::System => "system and program folders",
            Why::Trash => "trash",
            Why::Build => "build and cache folders",
            Why::Git => "git's own files",
            Why::Excluded => "excluded by you",
            Why::Link => "links, not followed",
            Why::SameFolder => "the same folder as another path",
            Why::Special => "not ordinary files",
        }
    }
}
#[derive(Serialize, Clone, PartialEq, Eq, Debug)]
pub struct Skipped {
    #[serde(serialize_with = "text::path")]
    pub path: PathBuf,
    pub reason: Why,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Box<str>>,
}

/// One file on the disk.
#[derive(Serialize, Clone, PartialEq, Eq, Debug)]
pub struct Copy {
    #[serde(serialize_with = "text::path")]
    pub path: PathBuf,
    #[serde(serialize_with = "utc")]
    pub modified: i64,
    /// More names of this same file. They take no space of their own.
    #[serde(serialize_with = "text::paths", skip_serializing_if = "Vec::is_empty")]
    pub hard_links: Vec<PathBuf>,
}
fn utc<S: Serializer>(time: &i64, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&text::utc(*time))
}
/// At least two separate files with the same bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Set {
    pub size: u64,
    pub files: Vec<Copy>,
}
impl Set {
    /// What would be free if only one stayed.
    pub fn wasted(&self) -> u64 {
        self.size * (self.files.len() as u64 - 1)
    }
}
impl Serialize for Set {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct All<'a> {
            size: u64,
            wasted: u64,
            files: &'a [Copy],
        }
        All { size: self.size, wasted: self.wasted(), files: &self.files }.serialize(s)
    }
}

#[derive(Default, Debug)]
pub struct Found {
    /// Most wasted space first.
    pub sets: Vec<Set>,
    pub skipped: Vec<Skipped>,
    /// Files that took part, folders they were in, and what was left out by size.
    pub files: u64,
    pub folders: u64,
    pub empty: u64,
    pub small: u64,
}
impl Found {
    pub fn wasted(&self) -> u64 {
        self.sets.iter().map(Set::wasted).sum()
    }
    pub fn by_reason(&self) -> BTreeMap<Why, Vec<&Skipped>> {
        let mut all: BTreeMap<Why, Vec<&Skipped>> = BTreeMap::new();
        for s in &self.skipped {
            all.entry(s.reason).or_default().push(s);
        }
        all
    }
    /// Everything, also what is left out of the text for people. Written piece by piece, as it can be large.
    pub fn json(&self, out: impl std::io::Write) -> serde_json::Result<()> {
        #[derive(Serialize)]
        struct Ignored {
            empty: u64,
            too_small: u64,
        }
        #[derive(Serialize)]
        struct All<'a> {
            wasted: u64,
            files_compared: u64,
            folders: u64,
            ignored: Ignored,
            sets: &'a [Set],
            could_not_read: Vec<String>,
            skipped: &'a [Skipped],
        }
        let all = All {
            wasted: self.wasted(),
            files_compared: self.files,
            folders: self.folders,
            ignored: Ignored { empty: self.empty, too_small: self.small },
            sets: &self.sets,
            could_not_read: self.skipped.iter().filter(|s| s.reason == Why::Unreadable).map(|s| text::exact(&s.path)).collect(),
            skipped: &self.skipped,
        };
        serde_json::to_writer_pretty(out, &all)
    }
}

/// None: cancelled.
pub fn find(options: &Options, watch: &Watch) -> Result<Option<Found>> {
    disk::see_cloud_files();
    let mut found = Found::default();
    let rules = Rules::new(options, &mut found)?;
    let Some(mut list) = List::read(&rules, &mut found, watch) else { return Ok(None) };
    let mut stats = std::mem::take(&mut list.stats);
    let Some(same) = same::find(&mut stats, |i| list.path(i), watch) else { return Ok(None) };
    found.files = stats.len() as u64;
    for (i, why) in same.lost {
        let (reason, detail) = match why {
            Lost::Unreadable(text) => (Why::Unreadable, Some(text.into())),
            Lost::Changed => (Why::Changed, None),
            Lost::Cloud => (Why::Cloud, None),
        };
        found.skipped.push(Skipped { path: list.path(i), reason, detail });
    }
    for group in same.groups {
        let size = stats[group[0]].size;
        let mut files: Vec<Copy> = Vec::new();
        let mut known: HashMap<Id, usize> = HashMap::new();
        let mut paths: Vec<(PathBuf, usize)> = group.into_iter().map(|i| (list.path(i), i)).collect();
        paths.sort();
        for (path, i) in paths {
            match stats[i].id.and_then(|id| known.get(&id)) {
                Some(&n) => files[n].hard_links.push(path),
                None => {
                    known.extend(stats[i].id.map(|id| (id, files.len())));
                    files.push(Copy { path, modified: stats[i].time, hard_links: Vec::new() });
                }
            }
        }
        if files.len() > 1 {
            found.sets.push(Set { size, files });
        }
    }
    found.sets.sort_by(|a, b| b.wasted().cmp(&a.wasted()).then(b.size.cmp(&a.size)).then_with(|| a.files[0].path.cmp(&b.files[0].path)));
    found.skipped.sort_by(|a, b| (a.reason, &a.path).cmp(&(b.reason, &b.path)));
    Ok(Some(found))
}

/// Where to look and where not.
struct Rules {
    roots: Vec<PathBuf>,
    /// A place inside another one is searched on its own, and not entered from the outer one. So a place that was
    /// named is always searched, even in a folder that is skipped otherwise, and nothing is searched twice.
    named: HashSet<PathBuf>,
    borders: HashMap<PathBuf, &'static str>,
    system: Option<System>,
    build: bool,
    min: u64,
    paths: HashSet<PathBuf>,
    names: Vec<String>,
}
impl Rules {
    fn new(o: &Options, found: &mut Found) -> Result<Rules> {
        let (mut paths, mut names) = (HashSet::new(), Vec::new());
        for e in &o.exclude {
            if e.contains(std::path::is_separator) || e.ends_with(':') {
                // `D:` alone means the current folder on that drive.
                let whole = if e.ends_with(':') { format!("{e}{}", std::path::MAIN_SEPARATOR) } else { e.clone() };
                paths.insert(disk::real(Path::new(&whole)).with_context(|| format!("cannot find {e}, which you want to exclude"))?);
            } else if !e.is_empty() {
                names.push(fold(e));
            }
        }
        let mut roots = Vec::new();
        if o.whole {
            let (drives, left_out) = disk::whole_system();
            found.skipped.extend(left_out.into_iter().map(|(path, why)| Skipped { path, reason: Why::Drive, detail: Some(why.into()) }));
            for d in drives {
                match disk::real(&d) {
                    Ok(d) => roots.push(d),
                    // A locked or broken drive must not stop the others.
                    Err(e) => found.skipped.push(Skipped { path: d, reason: Why::Unreadable, detail: Some(e.to_string().into()) }),
                }
            }
        } else {
            for p in &o.places {
                let at = disk::real(p).with_context(|| format!("cannot open {}", text::show(p)))?;
                if !fs::metadata(&at).with_context(|| format!("cannot open {}", text::show(p)))?.is_dir() {
                    bail!("{} is a file, name a folder or a drive", text::show(p));
                }
                roots.push(at);
            }
            if roots.is_empty() {
                bail!("choose at least one place to search");
            }
        }
        roots.sort();
        roots.dedup();
        roots.retain(|r| {
            let out = paths.contains(r);
            if out {
                found.skipped.push(Skipped { path: r.clone(), reason: Why::Excluded, detail: None });
            }
            !out
        });
        Ok(Rules { named: roots.iter().cloned().collect(), roots, borders: disk::borders(), system: (!o.system).then(System::default), build: o.build, min: o.min.max(1), paths, names })
    }

    /// Why a folder or file found on the way is left out.
    fn skip(&self, path: &Path, name: &OsStr, folder: bool, at_top: bool) -> Option<(Why, Option<Box<str>>)> {
        if folder && let Some(why) = self.borders.get(path) {
            return Some((Why::Mount, Some((*why).into())));
        }
        if self.paths.contains(path) || (!self.names.is_empty() && { let n = fold(&name.to_string_lossy()); self.names.iter().any(|p| matches(p, &n)) }) {
            return Some((Why::Excluded, None));
        }
        if let Some(system) = self.system.as_ref().filter(|_| folder || at_top) {
            if disk::is_trash(path) {
                return Some((Why::Trash, None));
            }
            if system.has(path) {
                return Some((Why::System, None));
            }
        }
        (folder && !self.build && name == ".git").then_some((Why::Git, None))
    }
}
/// Windows and macOS do not tell `Photo` and `photo` apart.
fn fold(name: &str) -> String {
    if cfg!(any(windows, target_os = "macos")) { name.to_lowercase() } else { name.to_string() }
}
/// `*` stands for any text, `?` for one character.
fn matches(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    let (mut i, mut j, mut star) = (0, 0, None);
    while j < n.len() {
        if p.get(i) == Some(&'*') {
            star = Some((i, j));
            i += 1;
        } else if p.get(i).is_some_and(|c| *c == '?' || *c == n[j]) {
            (i, j) = (i + 1, j + 1);
        } else if let Some((at, from)) = star {
            star = Some((at, from + 1));
            (i, j) = (at + 1, from + 1);
        } else {
            return false;
        }
    }
    p[i..].iter().all(|c| *c == '*')
}

/// Every file that takes part.
#[derive(Default)]
struct List {
    /// The folder it is in, and its name. A root has itself as parent and its full path as name.
    dirs: Vec<(u32, Box<OsStr>)>,
    names: Vec<(u32, Box<OsStr>)>,
    stats: Vec<Stat>,
}
#[derive(Default)]
struct Folder {
    files: Vec<(Box<OsStr>, Stat)>,
    dirs: Vec<(OsString, PathBuf, Option<Id>)>,
    skipped: Vec<Skipped>,
    empty: u64,
    small: u64,
    build: bool,
}

impl List {
    fn path(&self, i: usize) -> PathBuf {
        let (dir, name) = &self.names[i];
        let mut at = *dir as usize;
        let mut parts: Vec<&OsStr> = vec![name];
        while self.dirs[at].0 as usize != at {
            parts.push(&self.dirs[at].1);
            at = self.dirs[at].0 as usize;
        }
        let mut path = PathBuf::from(&self.dirs[at].1);
        path.extend(parts.into_iter().rev());
        path
    }

    /// Level by level, with several folders of one level at once. None: cancelled.
    fn read(rules: &Rules, found: &mut Found, watch: &Watch) -> Option<List> {
        let mut list = List::default();
        let mut seen: HashSet<Id> = HashSet::new();
        let mut level: Vec<(u32, PathBuf)> = Vec::new();
        for r in &rules.roots {
            let id = fs::metadata(r).ok().and_then(|m| Stat::of(&m).id);
            if id.is_none_or(|i| seen.insert(i)) {
                let n = list.dirs.len() as u32;
                list.dirs.push((n, r.as_os_str().into()));
                level.push((n, r.clone()));
            } else {
                found.skipped.push(Skipped { path: r.clone(), reason: Why::SameFolder, detail: None });
            }
        }
        let pool = same::threads(8);
        while !level.is_empty() {
            let folders: Vec<Folder> = pool.install(|| level.par_iter().map(|(_, path)| if watch.cancelled() { Folder::default() } else { read(path, rules, watch) }).collect());
            if watch.cancelled() {
                return None;
            }
            let mut next = Vec::new();
            for ((dir, path), folder) in level.into_iter().zip(folders) {
                if folder.build {
                    found.skipped.push(Skipped { path, reason: Why::Build, detail: None });
                    continue;
                }
                found.folders += 1;
                found.empty += folder.empty;
                found.small += folder.small;
                found.skipped.extend(folder.skipped);
                for (name, stat) in folder.files {
                    list.names.push((dir, name));
                    list.stats.push(stat);
                }
                for (name, path, id) in folder.dirs {
                    // The same folder again through a bind mount.
                    if id.is_none_or(|i| seen.insert(i)) {
                        next.push((list.dirs.len() as u32, path));
                        list.dirs.push((dir, name.into()));
                    } else {
                        found.skipped.push(Skipped { path, reason: Why::SameFolder, detail: None });
                    }
                }
            }
            level = next;
        }
        Some(list)
    }
}

fn read(path: &Path, rules: &Rules, watch: &Watch) -> Folder {
    let mut out = Folder::default();
    let unreadable = |path: PathBuf, e: std::io::Error| {
        let text = e.to_string();
        Skipped { path, reason: Why::Unreadable, detail: Some(text.split(" (os error").next().unwrap_or(&text).trim_end_matches('.').into()) }
    };
    let entries = match fs::read_dir(path) {
        Ok(list) => list,
        Err(e) => {
            out.skipped.push(unreadable(path.to_path_buf(), e));
            return out;
        }
    };
    let mut inner = Vec::new();
    let at_top = path.parent().is_none();
    let named = rules.named.contains(path);
    for entry in entries {
        // A folder on a slow network drive can hold a great many files.
        if watch.cancelled() {
            return out;
        }
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                out.skipped.push(unreadable(path.to_path_buf(), e));
                continue;
            }
        };
        let name = entry.file_name();
        if !rules.build && !named && BUILD_MARKS.iter().any(|m| name == *m) {
            return Folder { build: true, ..Default::default() };
        }
        let at = path.join(&name);
        let meta = match entry.metadata() {
            Ok(m) => m,
            Err(e) => {
                out.skipped.push(unreadable(at, e));
                continue;
            }
        };
        let (kind, stat) = (meta.file_type(), Stat::of(&meta));
        // On Windows this includes junctions and folders where another drive is mounted.
        let why = if kind.is_symlink() {
            Some((Why::Link, None))
        } else if kind.is_dir() && rules.named.contains(&at) {
            continue;
        } else if let Some(why) = rules.skip(&at, &name, kind.is_dir(), at_top) {
            Some(why)
        } else if disk::in_cloud(&meta) {
            Some((Why::Cloud, None))
        } else if !kind.is_dir() && !kind.is_file() {
            Some((Why::Special, None))
        } else {
            None
        };
        if let Some((reason, detail)) = why {
            out.skipped.push(Skipped { path: at, reason, detail });
        } else if kind.is_dir() {
            inner.push((name, at, stat.id));
        } else {
            watch.listed.fetch_add(1, Relaxed);
            match stat.size {
                0 => out.empty += 1,
                n if n < rules.min => out.small += 1,
                _ => out.files.push((name.into(), stat)),
            }
        }
    }
    for (name, at, id) in inner {
        // Files next to it tell whether `build` or `target` is what a tool made.
        if !rules.build && is_build_name(&at, |n| path.join(n).exists()) {
            out.skipped.push(Skipped { path: at, reason: Why::Build, detail: None });
        } else {
            out.dirs.push((name, at, id));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn patterns() {
        for (p, n, yes) in [("*.tmp", "a.tmp", true), ("*.tmp", "a.tmp.x", false), ("a?c*", "abcd", true), ("node_modules", "node_modules", true), ("*", "", true), ("a*b*c", "a-b-b-c", true), ("", "a", false)] {
            assert_eq!(matches(p, n), yes, "{p} {n}");
        }
    }
}
