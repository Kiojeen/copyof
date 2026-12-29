//! Everything found on disk, and which files hold the same content.
use crate::disk::{self, Id, Stat};
use crate::same::{self, Lost};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Folders are numbered so that everything inside one follows it directly:
/// folder `d` holds the folders `d..end` and the files in `files`.
pub struct Dir {
    pub path: PathBuf,
    pub parent: Option<usize>,
    pub depth: usize,
    pub end: usize,
    pub files: std::ops::Range<usize>,
}
pub struct Entry {
    pub path: PathBuf,
    pub dir: usize,
    pub stat: Stat,
    /// Files with the same number hold the same bytes. None: no other file does.
    pub content: Option<usize>,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Odd {
    Build,
    Link,
    Unreadable,
    /// Only in OneDrive, iCloud or the like. Reading it would download it.
    Cloud,
    Empty,
    Special,
    /// The same folder reached by a second path, as with a bind mount.
    SameFolder,
}
pub struct Skipped {
    pub path: PathBuf,
    pub dir: usize,
    pub kind: Odd,
}
#[derive(Default)]
pub struct Tree {
    pub dirs: Vec<Dir>,
    pub files: Vec<Entry>,
    pub skipped: Vec<Skipped>,
    /// Folders with a `.git` folder, or a `.git` file that points to one.
    pub repos: Vec<usize>,
    pub same: Vec<Vec<usize>>,
    seen: HashSet<Id>,
}

/// Cargo and many caches mark their folders with the first file; CMake with the other.
pub const BUILD_MARKS: [&str; 2] = ["CACHEDIR.TAG", "CMakeCache.txt"];

/// Folders a build makes again. A name alone is not enough when people also use it for their own work.
fn is_build(path: &Path) -> bool {
    BUILD_MARKS.iter().any(|m| path.join(m).exists()) || is_build_name(path, |n| path.parent().is_some_and(|p| p.join(n).exists()))
}
/// `there` tells whether a file is next to the folder.
pub fn is_build_name(path: &Path, there: impl Fn(&str) -> bool) -> bool {
    let beside = |names: &[&str]| names.iter().any(|n| there(n));
    match path.file_name().and_then(|n| n.to_str()).unwrap_or("") {
        "node_modules" | "__pycache__" => true,
        "target" => beside(&["Cargo.toml", "pom.xml"]),
        "build" => beside(&["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts", "package.json", "pubspec.yaml", "pyproject.toml", "setup.py"]),
        ".gradle" | ".cxx" => beside(&["build.gradle", "build.gradle.kts", "settings.gradle", "settings.gradle.kts"]),
        "dist" | "out" | ".next" | ".svelte-kit" | ".expo" | ".docusaurus" | ".nuxt" | ".output" => beside(&["package.json"]),
        ".venv" | "venv" => path.join("pyvenv.cfg").exists(),
        _ => false,
    }
}

impl Tree {
    /// Roots inside other roots are read once.
    pub fn read(roots: &[PathBuf]) -> std::io::Result<Tree> {
        let mut roots = roots.iter().map(|r| disk::real(r)).collect::<Result<Vec<_>, _>>()?;
        roots.sort();
        let mut kept: Vec<PathBuf> = Vec::new();
        for r in roots {
            if !kept.iter().any(|k| r.starts_with(k)) {
                kept.push(r);
            }
        }
        let mut tree = Tree::default();
        for r in &kept {
            tree.seen.extend(Stat::of(&fs::metadata(r)?).id);
            tree.walk(r.clone());
        }
        tree.find_same();
        Ok(tree)
    }

    fn skip(&mut self, path: PathBuf, dir: usize, kind: Odd) {
        self.skipped.push(Skipped { path, dir, kind });
    }

    /// Not recursive: a very deep tree would fill the stack.
    fn walk(&mut self, root: PathBuf) {
        enum Step {
            Enter(PathBuf, Option<usize>),
            Leave(usize),
        }
        let mut steps = vec![Step::Enter(root, None)];
        while let Some(step) = steps.pop() {
            match step {
                Step::Enter(path, parent) => {
                    let id = self.dirs.len();
                    steps.push(Step::Leave(id));
                    let inner = self.enter(path, parent);
                    steps.extend(inner.into_iter().rev().map(|p| Step::Enter(p, Some(id))));
                }
                Step::Leave(id) => {
                    self.dirs[id].end = self.dirs.len();
                    self.dirs[id].files.end = self.files.len();
                }
            }
        }
    }

    /// Takes in one folder and returns the folders in it.
    fn enter(&mut self, path: PathBuf, parent: Option<usize>) -> Vec<PathBuf> {
        let id = self.dirs.len();
        let depth = parent.map_or(0, |p| self.dirs[p].depth + 1);
        let first = self.files.len();
        self.dirs.push(Dir { path: path.clone(), parent, depth, end: 0, files: first..first });
        let mut inner = Vec::new();
        let Ok(list) = fs::read_dir(&path) else {
            self.skip(path, id, Odd::Unreadable);
            return inner;
        };
        let mut found = Vec::new();
        for entry in list {
            match entry {
                Ok(e) => found.push((e.path(), e.metadata())),
                Err(_) => self.skip(path.clone(), id, Odd::Unreadable),
            }
        }
        found.sort_by(|a, b| a.0.cmp(&b.0));
        for (p, meta) in found {
            let Ok(meta) = meta else {
                self.skip(p, id, Odd::Unreadable);
                continue;
            };
            // On Windows this includes junctions and folders where another drive is mounted.
            let (kind, stat) = (meta.file_type(), Stat::of(&meta));
            if p.file_name().is_some_and(|n| n == ".git") && !kind.is_symlink() {
                self.repos.push(id);
            } else if kind.is_symlink() {
                self.skip(p, id, Odd::Link);
            } else if disk::in_cloud(&meta) {
                self.skip(p, id, Odd::Cloud);
            } else if kind.is_dir() {
                if is_build(&p) {
                    self.skip(p, id, Odd::Build);
                } else if stat.id.is_none_or(|i| self.seen.insert(i)) {
                    inner.push(p);
                } else {
                    self.skip(p, id, Odd::SameFolder);
                }
            } else if !kind.is_file() {
                self.skip(p, id, Odd::Special);
            } else if stat.size == 0 {
                self.skip(p, id, Odd::Empty);
            } else {
                self.files.push(Entry { path: p, dir: id, stat, content: None });
            }
        }
        inner
    }

    fn find_same(&mut self) {
        let mut stats: Vec<Stat> = self.files.iter().map(|f| f.stat).collect();
        let same = same::find(&mut stats, |i| self.files[i].path.clone(), &Default::default()).expect("nobody can cancel this");
        for (file, stat) in self.files.iter_mut().zip(stats) {
            file.stat = stat;
        }
        self.same = same.groups;
        // A file nothing else matches in size is still lost if it cannot be read, but it is reported as only here anyway.
        for (n, group) in self.same.iter().enumerate() {
            for &i in group {
                self.files[i].content = Some(n);
            }
        }
        for (i, why) in same.lost {
            let (path, dir) = (self.files[i].path.clone(), self.files[i].dir);
            self.skip(path, dir, if why == Lost::Cloud { Odd::Cloud } else { Odd::Unreadable });
        }
    }

    pub fn inside(&self, d: usize, outer: usize) -> bool {
        (outer..self.dirs[outer].end).contains(&d)
    }
    pub fn overlap(&self, a: usize, b: usize) -> bool {
        self.inside(a, b) || self.inside(b, a)
    }
    pub fn size(&self, d: usize) -> u64 {
        self.files[self.dirs[d].files.clone()].iter().map(|f| f.stat.size).sum()
    }
    pub fn newest(&self, d: usize) -> i64 {
        self.files[self.dirs[d].files.clone()].iter().map(|f| f.stat.time).max().unwrap_or_default()
    }
}
