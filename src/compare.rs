//! Decides which folder is a copy of which, and what would be lost without it.
use crate::disk::{self, Id};
use crate::history;
pub use crate::text::show;
use crate::tree::{Odd, Tree};
use rayon::prelude::*;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Serialize, Clone, Copy, PartialEq, Eq, Debug, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every byte in it is also in the other folder.
    Safe,
    /// Every file that was compared is in the other folder, but some things need a look.
    Look,
    /// Nothing is only here, but the copies are in several places.
    Spread,
    /// It holds something no other scanned folder has.
    Unique,
}
#[derive(Serialize, Debug)]
pub struct Report {
    #[serde(serialize_with = "crate::text::path")]
    pub folder: PathBuf,
    #[serde(serialize_with = "crate::text::path")]
    pub copy_of: PathBuf,
    pub verdict: Verdict,
    pub identical: bool,
    pub files: usize,
    pub bytes: u64,
    /// Space the hard links would not give back.
    pub linked_bytes: u64,
    pub in_copy: usize,
    /// Not in `copy_of`, but in this other place.
    #[serde(serialize_with = "crate::text::pairs")]
    pub elsewhere: Vec<(PathBuf, PathBuf)>,
    #[serde(serialize_with = "crate::text::paths")]
    pub other_is_newer: Vec<PathBuf>,
    #[serde(serialize_with = "crate::text::paths")]
    pub this_is_newer: Vec<PathBuf>,
    /// Different content with the same time.
    #[serde(serialize_with = "crate::text::paths")]
    pub differs: Vec<PathBuf>,
    #[serde(serialize_with = "crate::text::paths")]
    pub missing: Vec<PathBuf>,
    pub only_here_bytes: u64,
    /// Not looked into, or lost with the folder.
    pub look: Vec<String>,
    pub notes: Vec<String>,
}

/// A copy can hide in at most this many places while guessing. The final check looks at all of them.
const MANY: usize = 64;

struct Finder<'a> {
    t: &'a Tree,
    paths: HashMap<&'a Path, usize>,
    /// Accepted: the folder, and every place it relies on.
    taken: Vec<(usize, Vec<usize>)>,
}

pub fn find(t: &Tree, min: u64) -> Vec<Report> {
    let guesses: Vec<(usize, Vec<usize>)> = (0..t.dirs.len())
        .into_par_iter()
        .filter(|&d| t.dirs[d].files.len() > 1 && t.size(d) >= min)
        .filter_map(|d| { let e = candidates(t, d); (!e.is_empty()).then_some((d, e)) })
        .collect();
    let mut order = guesses;
    // Highest first. Among equals the one untouched for longest is the likely copy.
    order.sort_by_key(|(d, _)| (t.dirs[*d].depth, t.newest(*d), std::cmp::Reverse(*d)));
    let known: HashSet<usize> = order.iter().map(|(d, _)| *d).collect();
    let mut f = Finder { t, paths: t.files.iter().enumerate().map(|(i, x)| (x.path.as_path(), i)).collect(), taken: Vec::new() };
    let mut loose = Vec::new();
    for (d, others) in &order {
        for &e in others {
            let e = f.level(*d, e);
            // A folder with nothing but one folder in it: name the one that lines up with the copy.
            let mut chain = std::iter::successors(Some(*d), |&x| {
                t.dirs.get(x + 1).filter(|y| y.parent == Some(x) && y.files == t.dirs[x].files).map(|_| x + 1)
            });
            if chain.any(|x| f.in_place(x, f.level(x, e)) > f.in_place(*d, e)) {
                continue;
            }
            let (ours, theirs) = (f.covered(*d, e), f.covered(e, *d));
            if ours < 1.0 && !f.aligned(*d, e) {
                loose.push((*d, e));
                continue;
            }
            let older = t.newest(e) < t.newest(*d);
            let better = match (ours == 1.0, theirs == 1.0) {
                (true, false) => false,
                (false, true) => true,
                // Of two equal folders, offer the one no project needs.
                (true, true) if project(&t.dirs[*d].path).is_some() != project(&t.dirs[e].path).is_some() => project(&t.dirs[*d].path).is_some(),
                _ if (ours - theirs).abs() > 0.1 => theirs > ours,
                _ => older,
            };
            let swap = known.contains(&e) && better;
            if (swap && f.take(e, *d)) || f.take(*d, e) {
                break;
            }
        }
    }
    for (d, e) in loose {
        if !f.taken.iter().any(|(x, _)| t.overlap(*x, d)) {
            f.take(d, e);
        }
    }
    let pairs: Vec<(usize, usize)> = f.taken.iter().map(|(d, on)| (*d, on[0])).collect();
    let mut reports: Vec<Report> = pairs.par_iter().map(|&(d, e)| f.report(d, e)).collect();
    reports.sort_by(|a, b| a.verdict.cmp(&b.verdict).then(b.bytes.cmp(&a.bytes)).then(a.folder.cmp(&b.folder)));
    reports
}

/// Folders holding at least half of the files in `d`, best first.
fn candidates(t: &Tree, d: usize) -> Vec<usize> {
    let files = t.dirs[d].files.clone();
    let total = files.len();
    let copies = |i: usize| t.files[i].content.map(|c| t.same[c].as_slice()).unwrap_or(&[]);
    if files.clone().filter(|&i| copies(i).iter().any(|j| !files.contains(j))).count() * 2 < total {
        return Vec::new();
    }
    let mut votes: HashMap<usize, usize> = HashMap::new();
    let mut voted: HashSet<usize> = HashSet::new();
    for i in files.clone() {
        voted.clear();
        for &j in copies(i).iter().filter(|j| !files.contains(j)).take(MANY) {
            let mut e = Some(t.files[j].dir);
            // Upwards until the folder also holds `d`.
            while let Some(x) = e.filter(|&x| !t.inside(d, x)) {
                if !voted.insert(x) {
                    break;
                }
                *votes.entry(x).or_default() += 1;
                e = t.dirs[x].parent;
            }
        }
    }
    let best = votes.values().copied().max().unwrap_or(0);
    if best * 2 < total {
        return Vec::new();
    }
    // For a partial copy, one stray file should not turn a project into the folder above it.
    let enough = if best == total { best } else { (best * 9).div_ceil(10).max(total.div_ceil(2)) };
    let mut list: Vec<usize> = votes.iter().filter(|(_, v)| **v >= enough).map(|(e, _)| *e).collect();
    let all: HashSet<usize> = list.iter().copied().collect();
    // Only the deepest: drop a folder when one inside it is good enough too.
    let above: HashSet<usize> = all
        .iter()
        .flat_map(|&e| std::iter::successors(t.dirs[e].parent, |&p| t.dirs[p].parent))
        .collect();
    list.retain(|e| !above.contains(e));
    list.sort_by_key(|e| (std::cmp::Reverse(votes[e]), t.files.len().min(t.dirs[*e].files.len()), *e));
    list.truncate(8);
    list
}

impl Finder<'_> {
    fn has(&self, i: usize, e: usize) -> bool {
        let there = &self.t.dirs[e].files;
        self.t.files[i].content.is_some_and(|c| self.t.same[c].iter().any(|j| there.contains(j)))
    }
    fn covered(&self, d: usize, e: usize) -> f64 {
        let files = self.t.dirs[d].files.clone();
        files.clone().filter(|&i| self.has(i, e)).count() as f64 / files.len().max(1) as f64
    }
    fn beside(&self, path: &Path, d: usize, e: usize) -> PathBuf {
        self.t.dirs[e].path.join(path.strip_prefix(&self.t.dirs[d].path).unwrap_or(path))
    }
    /// How many files sit in the same place in both.
    fn in_place(&self, d: usize, e: usize) -> usize {
        let same = |i: &usize| {
            let file = &self.t.files[*i];
            file.content.is_some() && self.paths.get(self.beside(&file.path, d, e).as_path()).is_some_and(|&j| self.t.files[j].content == file.content)
        };
        self.t.dirs[d].files.clone().filter(same).count()
    }
    /// At least half of the shared files do.
    fn aligned(&self, d: usize, e: usize) -> bool {
        self.in_place(d, e) * 2 >= self.t.dirs[d].files.clone().filter(|&i| self.has(i, e)).count()
    }
    /// The deepest folder with the files may be `b/src` when the copy is really `b`. Go up to where the paths agree best.
    fn level(&self, d: usize, e: usize) -> usize {
        std::iter::successors(Some(e), |&x| self.t.dirs[x].parent)
            .take_while(|&x| !self.t.inside(d, x))
            .map(|x| (self.in_place(d, x), self.t.dirs[x].depth, x))
            .max()
            .map_or(e, |(_, _, x)| x)
    }
    fn elsewhere(&self, i: usize, d: usize) -> Option<usize> {
        let ours = &self.t.dirs[d].files;
        self.t.same[self.t.files[i].content?].iter().copied().find(|j| !ours.contains(j))
    }

    /// Accepts "d is a copy of e", unless something it relies on was itself reported as a copy that relies on d.
    /// Without this, someone following every report could delete both copies.
    fn take(&mut self, d: usize, e: usize) -> bool {
        if self.taken.iter().any(|(x, _)| self.t.inside(d, *x)) {
            return false;
        }
        let mut needs = vec![e];
        needs.extend(self.t.dirs[d].files.clone().filter(|&i| !self.has(i, e)).filter_map(|i| self.elsewhere(i, d)).map(|j| self.t.files[j].dir));
        needs[1..].sort();
        needs.dedup();
        let mut todo = needs.clone();
        let mut done = vec![false; self.taken.len()];
        while let Some(x) = todo.pop() {
            if self.t.overlap(x, d) {
                return false;
            }
            for (n, (from, on)) in self.taken.iter().enumerate() {
                if !done[n] && self.t.overlap(x, *from) {
                    done[n] = true;
                    todo.extend(on);
                }
            }
        }
        // The highest folder says it all.
        self.taken.retain(|(x, _)| !self.t.inside(*x, d));
        self.taken.push((d, needs));
        true
    }

    fn report(&self, d: usize, e: usize) -> Report {
        let t = self.t;
        let files = t.dirs[d].files.clone();
        let inner = |p: &Path| p.strip_prefix(&t.dirs[d].path).unwrap_or(p).to_path_buf();
        let mut r = Report {
            folder: t.dirs[d].path.clone(),
            copy_of: t.dirs[e].path.clone(),
            verdict: Verdict::Unique,
            identical: false,
            files: files.len(),
            bytes: t.size(d),
            linked_bytes: 0,
            in_copy: 0,
            elsewhere: vec![],
            other_is_newer: vec![],
            this_is_newer: vec![],
            differs: vec![],
            missing: vec![],
            only_here_bytes: 0,
            look: vec![],
            notes: vec![],
        };
        let outside: HashSet<Id> = t.files.iter().enumerate().filter(|(i, _)| !files.contains(i)).filter_map(|(_, f)| f.stat.id).collect();
        for i in files.clone() {
            let file = &t.files[i];
            if file.stat.id.is_some_and(|id| outside.contains(&id)) {
                r.linked_bytes += file.stat.size;
            }
            if self.has(i, e) {
                r.in_copy += 1;
                continue;
            }
            if let Some(j) = self.elsewhere(i, d) {
                r.elsewhere.push((inner(&file.path), t.files[j].path.clone()));
                continue;
            }
            r.only_here_bytes += file.stat.size;
            match self.paths.get(self.beside(&file.path, d, e).as_path()).map(|&j| t.files[j].stat.time.cmp(&file.stat.time)) {
                None => &mut r.missing,
                Some(std::cmp::Ordering::Greater) => &mut r.other_is_newer,
                Some(std::cmp::Ordering::Less) => &mut r.this_is_newer,
                Some(std::cmp::Ordering::Equal) => &mut r.differs,
            }
            .push(inner(&file.path));
        }
        if r.linked_bytes > 0 {
            r.notes.push("some files are hard links to files outside this folder; deleting them frees no space".into());
        }
        if let Some(owner) = project(&r.folder) {
            r.look.push(format!("it is part of the project {}, which may need it where it is", show(&owner)));
        }
        let short_lived: &[&str] = if cfg!(windows) { &["$Recycle.Bin", "$RECYCLE.BIN", "Temp", ".cache", "tmp"] } else { &[".cache", "Trash", "tmp"] };
        let fleeting = |p: &Path| p.components().any(|c| short_lived.iter().any(|n| c.as_os_str() == *n));
        if fleeting(&r.copy_of) && !fleeting(&r.folder) {
            r.look.push("the other copy is in a cache, trash or temporary folder and may disappear".into());
        }
        self.skipped(d, e, &mut r);
        let lost = self.git(d, e, &mut r);
        let unique = r.missing.len() + r.other_is_newer.len() + r.this_is_newer.len() + r.differs.len();
        r.verdict = if unique > 0 || lost {
            Verdict::Unique
        } else if !r.elsewhere.is_empty() {
            Verdict::Spread
        } else if !r.look.is_empty() {
            Verdict::Look
        } else {
            Verdict::Safe
        };
        r.identical = r.verdict == Verdict::Safe && self.covered(e, d) == 1.0;
        r
    }

    fn skipped(&self, d: usize, e: usize, r: &mut Report) {
        let t = self.t;
        let mut list: HashMap<&str, Vec<String>> = HashMap::new();
        for s in &t.skipped {
            if s.kind == Odd::Link && !t.inside(s.dir, d) {
                // A link elsewhere may lead into this folder and would break.
                if fs::canonicalize(&s.path).is_ok_and(|to| to.starts_with(&t.dirs[d].path)) {
                    r.look.push(format!("{} is a link into this folder and would break", show(&s.path)));
                }
                continue;
            }
            if !t.inside(s.dir, d) {
                continue;
            }
            let twin = self.beside(&s.path, d, e);
            let label = match s.kind {
                Odd::Build => "build folders, not compared",
                Odd::Link if fs::read_link(&s.path).is_ok_and(|a| fs::read_link(&twin).is_ok_and(|b| a == b)) => continue,
                Odd::Link => "links that the other folder does not have",
                Odd::Unreadable => "could not be read",
                Odd::Cloud => "only in the cloud, not compared",
                Odd::Empty if fs::symlink_metadata(&twin).is_ok_and(|m| m.is_file()) => continue,
                Odd::Empty => "empty files whose names are not in the other folder",
                Odd::Special => "not ordinary files",
                Odd::SameFolder => "the same folder as another path (mounted twice), not compared",
            };
            list.entry(label).or_default().push(show(s.path.strip_prefix(&t.dirs[d].path).unwrap_or(&s.path)));
        }
        let mut list: Vec<_> = list.into_iter().collect();
        list.sort();
        for (label, mut names) in list {
            names.sort();
            names.dedup();
            let more = if names.len() > 3 { format!(" and {} more", names.len() - 3) } else { String::new() };
            r.look.push(format!("{} {label}: {}{more}", names.len(), names[..names.len().min(3)].join(", ")));
        }
    }

    /// Returns true when some history is only here.
    fn git(&self, d: usize, e: usize, r: &mut Report) -> bool {
        let t = self.t;
        let mut lost = false;
        let root = &t.dirs[d].path;
        for &x in t.repos.iter().filter(|x| !t.inside(**x, d)) {
            let dir = &t.dirs[x].path;
            let links = history::link(dir).filter(|p| p.starts_with(root));
            if links.is_some() || history::borrows(dir).iter().any(|p| p.starts_with(root)) {
                r.look.push(format!("the git repository {} needs this folder and would break without it", show(dir)));
            }
        }
        for &x in t.repos.iter().filter(|x| t.inside(**x, d)) {
            let dir = &t.dirs[x].path;
            let name = if x == d { String::new() } else { format!("{}: ", show(dir.strip_prefix(root).unwrap_or(dir))) };
            if let Some(to) = history::link(dir) {
                // Its commits live in another folder, but what is staged or checked out is tied to this one.
                r.look.push(format!("{name}git keeps this folder's history in {}", show(&to)));
                continue;
            }
            // A repository at the same place first, then any other one in the folder.
            let twin = self.beside(dir, d, e);
            let mut others: Vec<&Path> = t.repos.iter().filter(|o| t.inside(**o, e)).map(|o| t.dirs[*o].path.as_path()).collect();
            others.sort_by_key(|o| *o != twin);
            others.truncate(20);
            let mine = match history::read(dir) {
                Ok(h) => h,
                Err(why) => {
                    r.look.push(format!("{name}git history could not be read ({why})"));
                    continue;
                }
            };
            let best = others
                .iter()
                .filter_map(|o| history::read(o).ok().map(|h| (*o, history::missing(&mine, &h))))
                .min_by_key(|(_, (gone, _))| gone.len());
            let mut twin_repo = None;
            match best {
                None => {
                    lost = true;
                    r.look.push(format!("{name}its git history is only here"));
                }
                Some((o, (gone, note))) => {
                    twin_repo = Some(o);
                    lost |= !gone.is_empty();
                    r.look.extend(gone.into_iter().map(|g| format!("{name}{g}")));
                    r.notes.extend(note.into_iter().map(|n| format!("{name}{n}")));
                }
            }
            r.look.extend(history::extras(dir, twin_repo).into_iter().map(|x| format!("{name}{x}")));
        }
        lost
    }
}

/// The project a folder is a part of, looking above it on the disk. The home folder itself does not count.
fn project(d: &Path) -> Option<PathBuf> {
    const SIGNS: [&str; 14] = [
        ".git", "Cargo.toml", "package.json", "build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts", "pubspec.yaml", "pyproject.toml",
        "setup.py", "go.mod", "pom.xml", "CMakeLists.txt", "Makefile",
    ];
    let home = disk::home();
    d.ancestors()
        .skip(1)
        .filter(|p| Some(*p) != home.as_deref())
        .filter(|p| SIGNS.iter().any(|s| p.join(s).exists()))
        .last()
        .map(Path::to_path_buf)
}
