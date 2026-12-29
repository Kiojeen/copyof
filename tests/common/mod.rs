//! What the tests need to do differently on Windows and elsewhere.
#![allow(dead_code)]
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn ok(c: &mut Command) {
    let out = c.output().unwrap();
    assert!(out.status.success(), "{c:?} {}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
}

/// Unreadable until dropped. None: running as root, which can read everything.
pub fn locked(path: &Path) -> Option<Lock> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let before = fs::metadata(path).unwrap().permissions();
        fs::set_permissions(path, fs::Permissions::from_mode(0o000)).unwrap();
        let lock = Lock { path: path.into(), before };
        let readable = if path.is_dir() { fs::read_dir(path).is_ok() } else { fs::read(path).is_ok() };
        (!readable).then_some(lock)
    }
    #[cfg(windows)]
    {
        // Everyone, even the owner, is refused to read data or list the folder.
        ok(Command::new("icacls").arg(path).args(["/deny", "*S-1-1-0:(RD)"]));
        assert!(if path.is_dir() { fs::read_dir(path).is_err() } else { fs::read(path).is_err() });
        Some(Lock { path: path.into() })
    }
}
pub struct Lock {
    path: PathBuf,
    #[cfg(unix)]
    before: fs::Permissions,
}
impl Drop for Lock {
    fn drop(&mut self) {
        #[cfg(unix)]
        fs::set_permissions(&self.path, self.before.clone()).unwrap();
        #[cfg(windows)]
        ok(Command::new("icacls").arg(&self.path).args(["/remove:d", "*S-1-1-0"]));
    }
}

#[cfg(unix)]
pub fn copy_all(from: &Path, to: &Path) {
    ok(Command::new("cp").arg("-a").arg(from).arg(to));
}
#[cfg(unix)]
pub fn link_all(from: &Path, to: &Path) {
    ok(Command::new("cp").arg("-al").arg(from).arg(to));
}
/// `cp -a`: with the times, and links as links.
#[cfg(windows)]
pub fn copy_all(from: &Path, to: &Path) {
    each(from, to, &|a, b| {
        fs::copy(a, b).unwrap();
    });
}
#[cfg(windows)]
pub fn link_all(from: &Path, to: &Path) {
    each(from, to, &|a, b| fs::hard_link(a, b).unwrap());
}
#[cfg(windows)]
fn each(from: &Path, to: &Path, file: &dyn Fn(&Path, &Path)) {
    fs::create_dir(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let to = to.join(e.file_name());
        let kind = e.file_type().unwrap();
        if kind.is_symlink() {
            link_dir(&fs::read_link(e.path()).unwrap(), &to);
        } else if kind.is_dir() {
            each(&e.path(), &to, file);
        } else {
            file(&e.path(), &to);
        }
    }
}

/// A link to a folder. Windows lets everyone make junctions, but not symbolic links.
#[cfg(unix)]
pub fn link_dir(target: &Path, at: &Path) {
    std::os::unix::fs::symlink(target, at).unwrap();
}
#[cfg(windows)]
pub fn link_dir(target: &Path, at: &Path) {
    // To this command a slash starts an option.
    let text = |p: &Path| p.to_str().unwrap().replace('/', "\\");
    ok(Command::new("cmd").args(["/c", "mklink", "/J", &text(at), &text(target)]));
}

pub fn executable(_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(_path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Every name with its size and times, to see whether anything was written.
#[cfg(unix)]
pub fn state(root: &Path) -> String {
    let out = Command::new("find").arg(root).args(["-printf", "%p %s %T@ %C@ %i\n"]).output().unwrap();
    String::from_utf8(out.stdout).unwrap()
}
#[cfg(windows)]
pub fn state(root: &Path) -> String {
    let mut lines = Vec::new();
    let mut todo = vec![root.to_path_buf()];
    while let Some(dir) = todo.pop() {
        for e in fs::read_dir(dir).unwrap() {
            let e = e.unwrap();
            let m = fs::symlink_metadata(e.path()).unwrap();
            lines.push(format!("{} {} {:?} {:?}", e.path().display(), m.len(), m.modified().unwrap(), m.created().unwrap()));
            if m.file_type().is_dir() {
                todo.push(e.path());
            }
        }
    }
    lines.sort();
    lines.join("\n")
}
