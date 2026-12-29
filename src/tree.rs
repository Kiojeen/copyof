//! Everything found on disk, and which files hold the same content.
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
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
    pub size: u64,
    /// Seconds and nanoseconds.
    pub mtime: (i64, i64),
    pub inode: (u64, u64),
    /// Files with the same number hold the same bytes. None: no other file does.
    pub content: Option<usize>,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Odd {
    Build,
    Link,
    Unreadable,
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
    seen: HashSet<(u64, u64)>,
}

/// Folders a build makes again. A name alone is not enough when people also use it for their own work.
fn is_build(path: &Path) -> bool {
    let beside = |names: &[&str]| path.parent().is_some_and(|p| names.iter().any(|n| p.join(n).exists()));
    // Cargo and many caches mark their folders with this file; CMake with the other.
    if path.join("CACHEDIR.TAG").exists() || path.join("CMakeCache.txt").exists() {
        return true;
    }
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
        let mut roots = roots.iter().map(fs::canonicalize).collect::<Result<Vec<_>, _>>()?;
        roots.sort();
        let mut kept: Vec<PathBuf> = Vec::new();
        for r in roots {
            if !kept.iter().any(|k| r.starts_with(k)) {
                kept.push(r);
            }
        }
        let mut tree = Tree::default();
        for r in &kept {
            let meta = fs::metadata(r)?;
            tree.seen.insert((meta.dev(), meta.ino()));
            tree.walk(r.clone(), None);
        }
        tree.find_same();
        Ok(tree)
    }

    fn skip(&mut self, path: PathBuf, dir: usize, kind: Odd) {
        self.skipped.push(Skipped { path, dir, kind });
    }

    fn walk(&mut self, path: PathBuf, parent: Option<usize>) {
        let id = self.dirs.len();
        let depth = parent.map_or(0, |p| self.dirs[p].depth + 1);
        let first = self.files.len();
        self.dirs.push(Dir { path: path.clone(), parent, depth, end: 0, files: first..first });
        let mut inner = Vec::new();
        match fs::read_dir(&path) {
            Err(_) => self.skip(path, id, Odd::Unreadable),
            Ok(list) => {
                let mut paths = Vec::new();
                for entry in list {
                    match entry {
                        Ok(e) => paths.push(e.path()),
                        Err(_) => self.skip(path.clone(), id, Odd::Unreadable),
                    }
                }
                paths.sort();
                for p in paths {
                    let Ok(meta) = fs::symlink_metadata(&p) else {
                        self.skip(p, id, Odd::Unreadable);
                        continue;
                    };
                    let kind = meta.file_type();
                    if p.file_name().is_some_and(|n| n == ".git") && !kind.is_symlink() {
                        self.repos.push(id);
                    } else if kind.is_dir() {
                        if is_build(&p) {
                            self.skip(p, id, Odd::Build);
                        } else if self.seen.insert((meta.dev(), meta.ino())) {
                            inner.push(p);
                        } else {
                            self.skip(p, id, Odd::SameFolder);
                        }
                    } else if kind.is_symlink() {
                        self.skip(p, id, Odd::Link);
                    } else if !kind.is_file() {
                        self.skip(p, id, Odd::Special);
                    } else if meta.len() == 0 {
                        self.skip(p, id, Odd::Empty);
                    } else {
                        self.files.push(Entry {
                            path: p,
                            dir: id,
                            size: meta.len(),
                            mtime: (meta.mtime(), meta.mtime_nsec()),
                            inode: (meta.dev(), meta.ino()),
                            content: None,
                        });
                    }
                }
            }
        }
        for p in inner {
            self.walk(p, Some(id));
        }
        self.dirs[id].end = self.dirs.len();
        self.dirs[id].files.end = self.files.len();
    }

    /// Size first, then the first block, then every byte.
    fn find_same(&mut self) {
        let everything: Vec<usize> = (0..self.files.len()).collect();
        let sizes = regroup(vec![everything], |i| Some(self.files[i].size));
        let mut bad: Vec<usize> = Vec::new();
        let mut by = |groups: Vec<Vec<usize>>, limit: u64| {
            let list: Vec<usize> = groups.iter().flatten().copied().collect();
            let hashes: HashMap<usize, Option<blake3::Hash>> =
                list.par_iter().map(|&i| (i, hash(&self.files[i], limit).ok())).collect();
            bad.extend(list.iter().filter(|i| hashes[i].is_none()));
            regroup(groups, |i| hashes[&i])
        };
        let starts = by(sizes, 16 * 1024);
        self.same = by(starts, u64::MAX);
        // A file nothing else matches in size is still lost if it cannot be read, but it is reported as only here anyway.
        for (n, group) in self.same.iter().enumerate() {
            for &i in group {
                self.files[i].content = Some(n);
            }
        }
        for i in bad {
            let (path, dir) = (self.files[i].path.clone(), self.files[i].dir);
            self.skip(path, dir, Odd::Unreadable);
        }
    }

    pub fn inside(&self, d: usize, outer: usize) -> bool {
        (outer..self.dirs[outer].end).contains(&d)
    }
    pub fn overlap(&self, a: usize, b: usize) -> bool {
        self.inside(a, b) || self.inside(b, a)
    }
    pub fn size(&self, d: usize) -> u64 {
        self.files[self.dirs[d].files.clone()].iter().map(|f| f.size).sum()
    }
    pub fn newest(&self, d: usize) -> (i64, i64) {
        self.files[self.dirs[d].files.clone()].iter().map(|f| f.mtime).max().unwrap_or_default()
    }
}

/// Splits groups by a key and keeps the parts with more than one file.
fn regroup<K: std::hash::Hash + Eq>(groups: Vec<Vec<usize>>, key: impl Fn(usize) -> Option<K>) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    for group in groups {
        let mut parts: HashMap<K, Vec<usize>> = HashMap::new();
        for i in group {
            if let Some(k) = key(i) {
                parts.entry(k).or_default().push(i);
            }
        }
        out.extend(parts.into_values().filter(|p| p.len() > 1));
    }
    out.sort();
    out
}

fn hash(file: &Entry, limit: u64) -> std::io::Result<blake3::Hash> {
    let mut hasher = blake3::Hasher::new();
    let read = std::io::copy(&mut File::open(&file.path)?.take(limit), &mut hasher)?;
    // A file that changes while it is read proves nothing.
    if read != file.size.min(limit) {
        return Err(std::io::Error::other("the file changed"));
    }
    Ok(hasher.finalize())
}
