//! Duplicate files, on real disks. A wrong "same" is the worst thing this can say.
use copyof::disk::{self, Stat};
use copyof::files::{Found, Options, Why, find};
use copyof::same::{self, Lost, Stage, Watch};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

mod common;
use common::{link_dir, locked};

struct Place(tempfile::TempDir);
impl Place {
    fn new() -> Self {
        Place(tempfile::tempdir().unwrap())
    }
    fn at(&self, p: &str) -> PathBuf {
        // With the long form of the path, so that names of any length work on Windows.
        p.split('/').filter(|s| !s.is_empty()).fold(fs::canonicalize(self.0.path()).unwrap(), |a, s| a.join(s))
    }
    fn put(&self, p: &str, data: impl AsRef<[u8]>) {
        let p = self.at(p);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }
    fn options(&self) -> Options {
        Options { places: vec![self.at("")], ..Default::default() }
    }
    fn find(&self) -> Found {
        run(&self.options())
    }
    fn names(&self, f: &Found) -> Vec<Vec<String>> {
        f.sets.iter().map(|s| s.files.iter().map(|c| self.name(&c.path)).collect()).collect()
    }
    fn name(&self, p: &Path) -> String {
        p.strip_prefix(self.at("")).unwrap().to_string_lossy().replace('\\', "/")
    }
    fn skipped(&self, f: &Found, why: Why) -> Vec<String> {
        f.skipped.iter().filter(|s| s.reason == why).map(|s| self.name(&s.path)).collect()
    }
}
fn run(o: &Options) -> Found {
    find(o, &Watch::default()).unwrap().unwrap()
}

#[test]
fn equal_files_are_found_whatever_they_are_called() {
    let p = Place::new();
    p.put("a/one.txt", "hello");
    p.put("b/two.jpg", "hello");
    p.put("b/deep/er/three", "hello");
    p.put("other", "world");
    let f = p.find();
    assert_eq!(p.names(&f), [["a/one.txt", "b/deep/er/three", "b/two.jpg"]]);
    assert_eq!((f.sets[0].wasted(), f.wasted(), f.files, f.folders), (10, 10, 4, 5));
}
#[test]
fn the_same_size_start_and_end_with_another_middle_is_not_a_duplicate() {
    let p = Place::new();
    let mut data = vec![7u8; 3 << 20];
    p.put("a", &data);
    p.put("same", &data);
    data[1_500_000] = 8;
    p.put("b", &data);
    assert_eq!(p.names(&p.find()), [["a", "same"]]);
}
#[test]
fn sizes_around_the_first_piece() {
    let p = Place::new();
    for n in [1, 16 * 1024 - 1, 16 * 1024, 16 * 1024 + 1, (1 << 20) + 1] {
        let mut data = vec![1u8; n];
        p.put(&format!("{n}/a"), &data);
        p.put(&format!("{n}/b"), &data);
        data[n - 1] = 2;
        p.put(&format!("{n}/last-byte"), &data);
    }
    let f = p.find();
    assert_eq!(f.sets.len(), 5);
    assert!(f.sets.iter().all(|s| s.files.len() == 2 && s.files.iter().all(|c| !c.path.ends_with("last-byte"))));
}
#[test]
fn hard_links_are_one_file() {
    let p = Place::new();
    p.put("a", "x".repeat(100_000));
    fs::hard_link(p.at("a"), p.at("a-again")).unwrap();
    assert!(p.find().sets.is_empty());
    p.put("b", "x".repeat(100_000));
    fs::hard_link(p.at("b"), p.at("b-again")).unwrap();
    let f = p.find();
    assert_eq!(p.names(&f), [["a", "b"]]);
    assert_eq!(f.wasted(), 100_000);
    assert_eq!(f.sets[0].files[0].hard_links, [p.at("a-again")]);
}
#[test]
fn a_file_with_hard_links_is_judged_by_its_true_size() {
    // Windows keeps the old size in the folder of the other name until someone opens it there.
    let p = Place::new();
    p.put("one/a", "short");
    p.put("two/short", "short");
    fs::create_dir(p.at("three")).unwrap();
    fs::hard_link(p.at("one/a"), p.at("three/a")).unwrap();
    fs::write(p.at("one/a"), "a longer text").unwrap();
    p.put("two/long", "a longer text");
    assert_eq!(p.names(&p.find()), [["one/a", "two/long"]]);
}
#[test]
fn places_that_overlap_do_not_make_a_file_its_own_duplicate() {
    let p = Place::new();
    p.put("Photos/Trip/a.jpg", "picture");
    link_dir(&p.at("Photos"), &p.at("again"));
    let mut places = vec![p.at(""), p.at("Photos"), p.at("Photos/Trip"), p.at("Photos/Trip/.."), p.at("again")];
    let plain = disk::plain(&p.at("Photos"));
    places.push(format!("{}{}", plain.display(), std::path::MAIN_SEPARATOR).into());
    if cfg!(windows) {
        places.extend([plain.to_str().unwrap().to_uppercase().into(), plain.to_str().unwrap().replace('\\', "/").to_lowercase().into(), p.0.path().join("photos")]);
    }
    let f = run(&Options { places: places.clone(), ..Default::default() });
    assert_eq!((f.sets.len(), f.files), (0, 1));
    p.put("copy", "picture");
    assert_eq!(p.names(&run(&Options { places, ..Default::default() })), [["Photos/Trip/a.jpg", "copy"]]);
}
#[test]
fn links_are_not_followed_and_loops_end() {
    let (p, outside) = (Place::new(), Place::new());
    p.put("in/a", "text");
    outside.put("b", "text");
    link_dir(&p.at(""), &p.at("in/loop"));
    link_dir(&outside.at(""), &p.at("out"));
    let f = p.find();
    assert!(f.sets.is_empty());
    assert_eq!(p.skipped(&f, Why::Link), ["in/loop", "out"]);
    // But a link that was named is a place like any other.
    let f = run(&Options { places: vec![p.at("in"), p.at("out")], ..Default::default() });
    assert_eq!(f.sets.len(), 1);
}
#[test]
fn what_cannot_be_read_is_listed_and_stops_nothing() {
    let p = Place::new();
    for n in ["a", "b", "locked", "closed/c"] {
        p.put(n, "text");
    }
    let Some(_file) = locked(&p.at("locked")) else { return };
    let _folder = locked(&p.at("closed")).unwrap();
    let f = p.find();
    assert_eq!(p.names(&f), [["a", "b"]]);
    assert_eq!(p.skipped(&f, Why::Unreadable), ["closed", "locked"]);
    assert!(f.skipped.iter().all(|s| s.detail.as_ref().is_some_and(|d| !d.is_empty() && !d.contains("os error"))));
    let mut json = Vec::new();
    f.json(&mut json).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&json).unwrap();
    assert_eq!(json["could_not_read"].as_array().unwrap().len(), 2);
}
#[test]
fn a_file_that_changes_during_the_search_is_not_a_duplicate() {
    let p = Place::new();
    let data = vec![5u8; 200_000];
    let names = ["a", "b", "c"].map(|n| p.at(n));
    names.iter().for_each(|n| fs::write(n, &data).unwrap());
    let stats = || names.iter().map(|n| Stat::of(&fs::metadata(n).unwrap())).collect::<Vec<_>>();
    let ask = |when: Stage, watch: &Watch| {
        let mut list = stats();
        // `b` gets a new time with the same bytes, at the moment the search asks for its path in this stage.
        same::find(&mut list, |i| {
            if i == 1 && watch.stage() == when {
                fs::File::options().write(true).open(&names[1]).unwrap().set_modified(std::time::SystemTime::now() + Duration::from_secs(when as u64 * 100 + 50)).unwrap();
            }
            names[i].clone()
        }, watch).unwrap()
    };
    for when in [Stage::Contents, Stage::Checking] {
        let same = ask(when, &Watch::default());
        assert_eq!((same.groups, same.lost), (vec![vec![0, 2]], vec![(1, Lost::Changed)]), "{when:?}");
    }
}
#[test]
fn a_stop_works_in_the_middle_of_a_big_file() {
    let p = Place::new();
    // Holes: large to read, but they take no space. Windows has to be asked for that.
    for n in ["a", "b"] {
        fs::File::create(p.at(n)).unwrap();
        #[cfg(windows)]
        assert!(Command::new("fsutil").args(["sparse", "setflag"]).arg(disk::plain(&p.at(n))).output().unwrap().status.success());
        fs::File::options().write(true).open(p.at(n)).unwrap().set_len(200 << 30).unwrap();
    }
    let watch = Watch::default();
    let stopped = std::thread::scope(|s| {
        let work = s.spawn(|| find(&p.options(), &watch).unwrap());
        while watch.stage() != Stage::Contents || watch.done.load(std::sync::atomic::Ordering::Relaxed) == 0 {
            assert!(!work.is_finished());
            std::thread::sleep(Duration::from_millis(5));
        }
        watch.cancel();
        let from = Instant::now();
        assert!(work.join().unwrap().is_none());
        from.elapsed()
    });
    assert!(stopped < Duration::from_secs(1), "{stopped:?}");
}
#[test]
fn arabic_and_other_names() {
    let p = Place::new();
    let names = ["تقرير المبيعات 2024 (1).pdf", "صور/لا إله.jpg", "日本/😀.txt"];
    names.iter().for_each(|n| p.put(n, "text"));
    let mut found = p.names(&p.find()).remove(0);
    let mut want = names.map(String::from).to_vec();
    found.sort();
    want.sort();
    assert_eq!(found, want);
}
#[test]
fn very_long_paths_and_odd_names() {
    let p = Place::new();
    let deep = ["folder with a long name so that the path gets far too long"; 8].join("/");
    p.put(&format!("{deep}/a"), "text");
    p.put("a", "text");
    // Only the long form of a path can reach these on Windows.
    p.put("dots...", "text");
    p.put("space ", "text");
    #[cfg(windows)]
    let odd: std::ffi::OsString = std::os::windows::ffi::OsStringExt::from_wide(&[0x61, 0xD800, 0x62]);
    #[cfg(target_os = "linux")]
    let odd: std::ffi::OsString = std::os::unix::ffi::OsStringExt::from_vec(vec![b'a', 0xff, b'b']);
    #[cfg(not(any(windows, target_os = "linux")))]
    let odd = std::ffi::OsString::from("macOS refuses such names");
    fs::write(p.at("").join(&odd), "text").unwrap();
    let f = p.find();
    assert_eq!(f.sets[0].files.len(), 5, "{f:#?}");
    assert!(f.sets[0].files.iter().any(|c| c.path.file_name() == Some(&odd)));
    f.json(std::io::sink()).unwrap();
}
#[test]
fn empty_and_small_files_are_ignored_and_counted() {
    let p = Place::new();
    for side in ["a", "b"] {
        p.put(&format!("{side}/empty"), "");
        p.put(&format!("{side}/small"), "12345");
        p.put(&format!("{side}/big"), "1234567890");
    }
    let f = run(&Options { min: 10, ..p.options() });
    assert_eq!((p.names(&f), f.empty, f.small, f.files), (vec![vec!["a/big".into(), "b/big".into()]], 2, 2, 2));
    assert_eq!(p.find().sets.len(), 2);
}
#[test]
fn build_folders_and_git_are_left_out_unless_asked_for() {
    let p = Place::new();
    p.put("src/a", "text");
    p.put("Cargo.toml", "x");
    for n in ["target/a", ".git/a", "node_modules/a", "cache/a"] {
        p.put(n, "text");
    }
    p.put("cache/CACHEDIR.TAG", "tag");
    let f = p.find();
    assert!(f.sets.is_empty());
    assert_eq!((p.skipped(&f, Why::Build), p.skipped(&f, Why::Git)), (vec!["cache".into(), "node_modules".into(), "target".into()], vec![".git".into()]));
    assert_eq!(run(&Options { build: true, ..p.options() }).sets[0].files.len(), 5);
    // A place that was named counts, also next to the folder it is in.
    let f = run(&Options { places: vec![p.at(""), p.at("node_modules"), p.at("cache")], ..Default::default() });
    assert_eq!(p.names(&f), [["cache/a", "node_modules/a", "src/a"]]);
}
#[test]
fn the_trash_is_left_out_unless_asked_for() {
    let p = Place::new();
    let bin = if cfg!(windows) { "$Recycle.Bin" } else { ".Trash-1000" };
    p.put("a", "text");
    p.put(&format!("{bin}/a"), "text");
    let f = p.find();
    assert_eq!((f.sets.len(), p.skipped(&f, Why::Trash)), (0, vec![bin.to_string()]));
    assert_eq!(run(&Options { system: true, ..p.options() }).sets.len(), 1);
}
#[test]
fn excluding_by_path_and_by_name() {
    let p = Place::new();
    for n in ["a", "x/a", "x/y/a", "z/a", "z/a.TMP"] {
        p.put(n, "text");
    }
    let without = |list: &[&str]| run(&Options { exclude: list.iter().map(|s| s.to_string()).collect(), ..p.options() });
    let x = disk::plain(&p.at("x"));
    let f = without(&[x.to_str().unwrap(), "*.TMP"]);
    assert_eq!(p.names(&f), [["a", "z/a"]]);
    assert_eq!(p.skipped(&f, Why::Excluded), ["x", "z/a.TMP"]);
    assert_eq!(p.names(&without(&["x", "?.TMP"])), [["a", "z/a"]]);
    let gone = p.at("gone");
    assert!(find(&Options { exclude: vec![gone.to_str().unwrap().into()], ..p.options() }, &Watch::default()).is_err());
}
#[test]
fn a_place_that_is_missing_or_a_file_is_an_error() {
    let p = Place::new();
    p.put("a", "text");
    for bad in ["gone", "a"] {
        assert!(find(&Options { places: vec![p.at(bad)], ..Default::default() }, &Watch::default()).is_err());
    }
}
#[test]
fn the_command_line() {
    let p = Place::new();
    p.put("a/تقرير.pdf", "x".repeat(3000));
    p.put("b/تقرير.pdf", "x".repeat(3000));
    let run = |args: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_copyof")).args(args).current_dir(disk::plain(&p.at(""))).output().unwrap();
        (out.status.success(), String::from_utf8(out.stdout).unwrap(), String::from_utf8(out.stderr).unwrap())
    };
    // The current folder when none is named, as without --files.
    let (ok, text, err) = run(&["--files"]);
    assert!(ok && err.is_empty(), "{err}");
    assert!(text.contains("2.9 KB wasted: 2 files of 2.9 KB each") && text.contains("تقرير.pdf") && text.contains("Nothing was changed."), "{text}");
    assert!(!text.contains(r"\\?\"), "{text}");
    let (ok, text, _) = run(&["--files", "--json", "a", "b"]);
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(ok);
    assert_eq!((json["wasted"].as_u64(), json["sets"][0]["files"].as_array().unwrap().len()), (Some(3000), 2));
    assert!(json["sets"][0]["files"][0]["modified"].as_str().unwrap().ends_with('Z'));
    let (ok, text, _) = run(&["--files", "--min", "4K"]);
    assert!(ok && text.contains("No duplicate files."), "{text}");
    let (ok, _, err) = run(&["--all"]);
    assert!(!ok && err.contains("copyof --files --all"), "{err}");
    let (ok, _, err) = run(&["--files", "--all", "a"]);
    assert!(!ok && err.contains("cannot be used with"), "{err}");
}
