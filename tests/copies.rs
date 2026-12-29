//! Real folders and real git repositories. A wrong "can go" is the worst thing this program can do.
use copyof::compare::{Report, Verdict, find};
use copyof::tree::Tree;
use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime};

struct Place(tempfile::TempDir);
impl Place {
    fn new() -> Self {
        Place(tempfile::tempdir().unwrap())
    }
    fn at(&self, p: &str) -> PathBuf {
        self.0.path().join(p)
    }
    fn put(&self, p: &str, text: &str) {
        let p = self.at(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    /// Ten files, each different.
    fn project(&self, name: &str) {
        for i in 0..10 {
            self.put(&format!("{name}/src/{i}.txt"), &format!("text of file number {i}"));
        }
    }
    fn copy(&self, a: &str, b: &str) {
        assert!(Command::new("cp").arg("-a").arg(self.at(a)).arg(self.at(b)).status().unwrap().success());
    }
    fn age(&self, p: &str, days: u64) {
        fs::File::options().write(true).open(self.at(p)).unwrap().set_modified(SystemTime::now() - Duration::from_secs(days * 86400)).unwrap();
    }
    fn git(&self, dir: &str, args: &[&str]) {
        let out = Command::new("git")
            .args(["-c", "user.name=t", "-c", "user.email=t@t", "-c", "commit.gpgsign=false", "-c", "init.defaultBranch=main", "-c", "protocol.file.allow=always"])
            .args(args)
            .current_dir(self.at(dir))
            .envs([("GIT_CONFIG_GLOBAL", "/dev/null"), ("GIT_CONFIG_SYSTEM", "/dev/null")])
            .output()
            .unwrap();
        assert!(out.status.success(), "{args:?} {}", String::from_utf8_lossy(&out.stderr));
    }
    fn repo(&self, name: &str) {
        self.project(name);
        self.git(name, &["init", "-q"]);
        self.git(name, &["add", "."]);
        self.git(name, &["commit", "-qm", "one"]);
    }
    fn find(&self) -> Vec<Report> {
        find(&Tree::read(&[self.0.path().to_path_buf()]).unwrap(), 0)
    }
    /// The only report, whichever of the two folders it chose.
    fn one(&self) -> Report {
        let mut all = self.find();
        assert_eq!(all.len(), 1, "{all:#?}");
        all.remove(0)
    }
    fn name(&self, p: &Path) -> String {
        p.strip_prefix(fs::canonicalize(self.0.path()).unwrap()).unwrap().to_str().unwrap().into()
    }
    fn can_go(&self) -> Vec<String> {
        self.find().iter().filter(|r| r.verdict == Verdict::Safe).map(|r| self.name(&r.folder)).collect()
    }
}
fn says(r: &Report, text: &str) -> bool {
    r.look.iter().any(|l| l.contains(text))
}

#[test]
fn identical_folders_are_reported_once() {
    let p = Place::new();
    p.project("a");
    p.copy("a", "b");
    let r = p.one();
    assert!(r.identical && r.verdict == Verdict::Safe);
}
#[test]
fn three_copies_never_all_go() {
    let p = Place::new();
    p.project("a");
    p.copy("a", "b");
    p.copy("a", "c");
    assert_eq!(p.can_go().len(), 2);
}
#[test]
fn deleting_everything_that_can_go_loses_nothing() {
    // Copies inside copies, in both directions.
    let p = Place::new();
    p.project("a");
    p.project("x/deep");
    for i in 0..10 {
        p.put(&format!("x/more/{i}"), &format!("more {i}"));
        p.put(&format!("y/again/{i}"), &format!("more {i}"));
    }
    p.copy("x", "z");
    p.copy("a", "y/a");
    let contents = |p: &Place| {
        let t = Tree::read(&[p.0.path().to_path_buf()]).unwrap();
        let mut all: Vec<_> = t.files.iter().map(|f| fs::read(&f.path).unwrap()).collect();
        all.sort();
        all.dedup();
        all
    };
    let before = contents(&p);
    let go = p.can_go();
    assert!(go.len() >= 2, "{go:?}");
    for d in go {
        fs::remove_dir_all(p.at(&d)).unwrap();
    }
    assert_eq!(contents(&p), before);
}
#[test]
fn an_old_copy_with_changes() {
    let p = Place::new();
    p.project("new");
    p.copy("new", "old");
    p.put("new/src/0.txt", "a later version");
    p.put("old/src/1.txt", "worked on in the wrong folder");
    p.put("old/src/notes.txt", "never copied");
    for i in 0..10 {
        p.age(&format!("new/src/{i}.txt"), 5);
        p.age(&format!("old/src/{i}.txt"), 20);
    }
    p.age("old/src/1.txt", 1);
    p.age("old/src/notes.txt", 30);
    p.put("new/src/extra1", "e1");
    p.put("new/src/extra2", "e2");
    let r = p.one();
    assert_eq!((p.name(&r.folder), r.verdict), ("old".into(), Verdict::Unique));
    assert_eq!(r.other_is_newer, [PathBuf::from("src/0.txt")]);
    assert_eq!(r.this_is_newer, [PathBuf::from("src/1.txt")]);
    assert_eq!(r.missing, [PathBuf::from("src/notes.txt")]);
    assert_eq!(r.in_copy, 8);
}
#[test]
fn a_smaller_folder_inside_a_bigger_one() {
    let p = Place::new();
    p.project("deep/er/part");
    p.copy("deep/er/part", "part");
    p.put("part/new.txt", "the bigger folder has more");
    let r = p.one();
    assert_eq!((p.name(&r.folder), p.name(&r.copy_of)), ("deep/er/part".into(), "part".into()));
    assert_eq!(r.verdict, Verdict::Safe);
}
#[test]
fn one_changed_byte_in_a_big_file_with_the_same_date() {
    let p = Place::new();
    p.project("a");
    let mut big = vec![7u8; 3 << 20];
    fs::write(p.at("a/big"), &big).unwrap();
    p.copy("a", "b");
    big[2 << 20] = 8;
    fs::write(p.at("b/big"), &big).unwrap();
    let time = fs::metadata(p.at("a/big")).unwrap().modified().unwrap();
    fs::File::options().write(true).open(p.at("b/big")).unwrap().set_modified(time).unwrap();
    let r = p.one();
    assert_eq!(r.verdict, Verdict::Unique);
    assert_eq!(r.differs, [PathBuf::from("big")]);
}
#[test]
fn unreadable_files_and_folders_never_count_as_copied() {
    let p = Place::new();
    p.project("a");
    p.copy("a", "b");
    let set = |f: &str, m| fs::set_permissions(p.at(f), fs::Permissions::from_mode(m)).unwrap();
    for name in ["a/src/3.txt", "b/src/3.txt"] {
        set(name, 0o000);
        if fs::read(p.at(name)).is_ok() {
            return; // running as root
        }
        assert_eq!(p.one().verdict, Verdict::Unique, "{name}");
        set(name, 0o644);
    }
    for side in ["a", "b"] {
        fs::create_dir(p.at(&format!("{side}/closed"))).unwrap();
        set(&format!("{side}/closed"), 0o000);
    }
    let r = p.one();
    assert!(r.verdict == Verdict::Look && says(&r, "could not be read"), "{r:#?}");
    for side in ["a", "b"] {
        set(&format!("{side}/closed"), 0o755);
    }
}
#[test]
fn two_halves_in_different_places() {
    let p = Place::new();
    p.project("whole");
    for i in 0..10 {
        let half = if i < 6 { "one" } else { "two" };
        p.put(&format!("{half}/{i}.txt"), &format!("text of file number {i}"));
        p.put(&format!("{half}/own{i}"), &format!("own {i}"));
        p.put(&format!("{half}/other{i}"), &format!("other {i}"));
    }
    let r = p.one();
    assert_eq!(p.name(&r.folder), "whole/src");
    assert_eq!(r.verdict, Verdict::Spread);
    assert_eq!((r.in_copy, r.elsewhere.len()), (6, 4));
}
#[test]
fn skipped_things_stop_a_plain_yes() {
    let p = Place::new();
    p.project("a");
    p.copy("a", "b");
    for side in ["a", "b"] {
        p.put(&format!("{side}/node_modules/x/i.js"), "x");
        p.put(&format!("{side}/empty-both"), "");
        symlink("src/0.txt", p.at(&format!("{side}/link-both"))).unwrap();
    }
    let r = p.one();
    assert_eq!(r.verdict, Verdict::Look);
    assert!(says(&r, "build folders") && !says(&r, "empty") && !says(&r, "links"));
    for side in ["a", "b"] {
        fs::remove_dir_all(p.at(side).join("node_modules")).unwrap();
        p.put(&format!("{side}/empty-{side}"), "");
        symlink("/nowhere", p.at(&format!("{side}/link-{side}"))).unwrap();
    }
    let r = p.one();
    assert!(r.verdict == Verdict::Look && says(&r, "empty files") && says(&r, "links that"), "{r:#?}");
}
#[test]
fn a_folder_of_your_own_called_build_is_compared() {
    let p = Place::new();
    p.project("a/build");
    p.copy("a", "b");
    p.put("b/build/mine.txt", "x");
    p.put("a/build/mine.txt", "y");
    assert_eq!(p.one().verdict, Verdict::Unique);
}
#[test]
fn links_from_outside_would_break() {
    let p = Place::new();
    p.project("a");
    p.copy("a", "b");
    for side in ["a", "b"] {
        symlink(p.at(&format!("{side}/src")), p.at(&format!("to-{side}"))).unwrap();
    }
    assert!(says(&p.one(), "would break"));
}
#[test]
fn hard_links_are_copies_that_free_nothing() {
    let p = Place::new();
    p.project("a");
    assert!(Command::new("cp").arg("-al").arg(p.at("a")).arg(p.at("b")).status().unwrap().success());
    assert_eq!(fs::metadata(p.at("a/src/0.txt")).unwrap().ino(), fs::metadata(p.at("b/src/0.txt")).unwrap().ino());
    let r = p.one();
    assert_eq!((r.verdict, r.linked_bytes), (Verdict::Safe, r.bytes));
    assert!(r.notes.iter().any(|n| n.contains("hard links")));
}
#[test]
fn git_same_history() {
    let p = Place::new();
    p.repo("a");
    p.copy("a", "b");
    let r = p.one();
    assert_eq!(r.verdict, Verdict::Safe, "{r:#?}");
}
#[test]
fn git_history_only_in_one() {
    // The files are equal every time; only what git keeps is different, first in one and then in the other.
    type Change = fn(&Place, &str);
    let traps: [(&str, Change); 7] = [
        ("stash", |p, d| {
            p.put(&format!("{d}/src/0.txt"), "half done");
            p.git(d, &["stash", "-q"]);
        }),
        ("commit", |p, d| {
            p.git(d, &["checkout", "-qb", "idea"]);
            p.git(d, &["commit", "-q", "--allow-empty", "-m", "idea"]);
            p.git(d, &["checkout", "-q", "main"]);
        }),
        ("commit", |p, d| {
            p.git(d, &["checkout", "-q", "--detach"]);
            p.git(d, &["commit", "-q", "--allow-empty", "-m", "no branch"]);
        }),
        ("by name", |p, d| p.git(d, &["branch", "bookmark"])),
        ("points to", |p, d| {
            for (side, text) in [("a", "one"), ("b", "two")] {
                p.git(side, &["tag", "-a", "v1", "-m", if side == d { text } else { "three" }]);
            }
        }),
        ("staged", |p, d| {
            p.put(&format!("{d}/src/0.txt"), "staged, then changed back");
            p.git(d, &["add", "."]);
            p.put(&format!("{d}/src/0.txt"), "text of file number 0");
        }),
        ("only here", |p, d| {
            let other = if d == "a" { "b" } else { "a" };
            fs::remove_dir_all(p.at(other).join(".git")).unwrap();
        }),
    ];
    for (word, change) in traps {
        for side in ["a", "b"] {
            let p = Place::new();
            p.repo("a");
            p.copy("a", "b");
            // Untouched for longer, so this is the side the program offers to delete.
            for i in 0..10 {
                p.age(&format!("{side}/src/{i}.txt"), 50);
            }
            change(&p, side);
            for i in 0..10 {
                p.age(&format!("{side}/src/{i}.txt"), 50);
            }
            let r = p.one();
            assert_eq!(p.name(&r.folder), side, "{word}");
            assert_eq!(r.verdict, Verdict::Unique, "{word} {r:#?}");
            assert!(says(&r, word), "{word} {r:#?}");
        }
    }
}
#[test]
fn an_older_stash_is_seen_too() {
    let p = Place::new();
    p.repo("a");
    for text in ["first", "second"] {
        p.put("a/src/0.txt", text);
        p.git("a", &["stash", "-q"]);
    }
    p.copy("a", "b");
    p.git("b", &["stash", "drop", "-q", "stash@{1}"]);
    for i in 0..10 {
        p.age(&format!("a/src/{i}.txt"), 50);
    }
    let r = p.one();
    assert!(p.name(&r.folder) == "a" && r.verdict == Verdict::Unique && says(&r, "1 git stash"), "{r:#?}");
}
#[test]
fn a_repository_others_lean_on() {
    let p = Place::new();
    p.repo("a");
    for i in 0..10 {
        p.age(&format!("a/src/{i}.txt"), 50);
    }
    p.git(".", &["clone", "-q", "--shared", "a", "b"]);
    let r = p.one();
    assert!(p.name(&r.folder) == "a" && r.verdict != Verdict::Safe && says(&r, "would break"), "{r:#?}");
    let p = Place::new();
    p.repo("a");
    for i in 0..10 {
        p.age(&format!("a/src/{i}.txt"), 50);
    }
    p.git("a", &["worktree", "add", "-q", "--detach", "../b"]);
    let r = p.one();
    assert!(p.name(&r.folder) == "a" && r.verdict != Verdict::Safe && says(&r, "would break"), "{r:#?}");
}
#[test]
fn a_damaged_repository_is_not_trusted() {
    let p = Place::new();
    p.repo("a");
    p.copy("a", "b");
    for side in ["a", "b"] {
        fs::remove_dir_all(p.at(side).join(".git/objects")).unwrap();
        fs::create_dir(p.at(side).join(".git/objects")).unwrap();
    }
    assert_ne!(p.one().verdict, Verdict::Safe);
}
#[test]
fn nothing_from_the_repository_runs_and_nothing_is_written() {
    let p = Place::new();
    p.repo("a");
    p.put("a/src/0.txt", "x");
    p.git("a", &["stash", "-q"]);
    let bad = p.at("bad.sh");
    fs::write(&bad, format!("#!/bin/sh\ntouch {}\ncat\n", p.at("ran").display())).unwrap();
    fs::set_permissions(&bad, fs::Permissions::from_mode(0o755)).unwrap();
    let bad = bad.to_str().unwrap();
    for (key, value) in [("core.fsmonitor", bad), ("core.pager", bad), ("gpg.program", bad), ("log.showSignature", "true"), ("diff.external", bad), ("filter.x.clean", bad), ("core.sshCommand", bad)] {
        p.git("a", &["config", key, value]);
    }
    fs::write(p.at("a/.git/info/attributes"), "* filter=x\n").unwrap();
    p.copy("a", "b");
    let state = || {
        let out = Command::new("find").arg(p.0.path()).args(["-printf", "%p %s %T@ %C@ %i\n"]).output().unwrap();
        String::from_utf8(out.stdout).unwrap()
    };
    let before = state();
    let out = Command::new(env!("CARGO_BIN_EXE_copyof")).arg(p.0.path()).args(["--json", "--min", "0"]).output().unwrap();
    assert!(out.status.success());
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["folders"][0]["verdict"], "safe", "{json:#}");
    assert_eq!(state(), before);
}
#[test]
fn the_same_root_twice_is_not_a_copy_of_itself() {
    let p = Place::new();
    p.project("a");
    symlink(p.at("a"), p.at("again")).unwrap();
    let t = Tree::read(&[p.at("a"), p.at("a/src"), p.at("again")]).unwrap();
    assert!(find(&t, 0).is_empty());
}
#[test]
fn part_of_a_project_is_not_a_plain_yes() {
    // Two projects with the same fonts: each still needs its own.
    let p = Place::new();
    p.project("one/fonts");
    p.copy("one", "two");
    for side in ["one", "two"] {
        p.put(&format!("{side}/Cargo.toml"), side);
        for i in 0..30 {
            p.put(&format!("{side}/code/{i}"), &format!("{side} {i}"));
        }
    }
    let r = p.one();
    assert!(r.verdict == Verdict::Look && says(&r, "part of the project"), "{r:#?}");
}
#[test]
fn sources_are_not_a_copy_of_what_a_build_made_from_them() {
    let p = Place::new();
    p.project("site/static");
    p.put("site/package.json", "{}");
    p.copy("site/static", "site/build");
    assert!(p.find().is_empty());
}
#[test]
fn a_loose_copy_goes_before_the_one_a_project_uses() {
    for loose in ["a", "z"] {
        let p = Place::new();
        p.project("m/fonts");
        p.put("m/Cargo.toml", "x");
        for i in 0..30 {
            p.put(&format!("m/code/{i}"), &format!("{i}"));
        }
        p.copy("m/fonts", loose);
        assert_eq!(p.can_go(), [loose]);
    }
}
