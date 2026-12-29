//! Which rows of a grouped list are visible. Only two numbers per visible row, so a result with a million files opens at once.
use crate::disk;
use crate::files::{Found, Skipped, Why};
use crate::text;
use std::path::Path;

pub struct Rows {
    /// How many lines each group has below its heading.
    lens: Vec<u32>,
    open: Vec<bool>,
    /// The group, and 0 for its heading or the number of the line below it.
    rows: Vec<(u32, u32)>,
}
/// Rows that came or went, for the list on the screen.
#[derive(PartialEq, Eq, Debug)]
pub struct Change {
    pub at: usize,
    pub added: usize,
    pub removed: usize,
}
impl Rows {
    pub fn new(lens: Vec<u32>) -> Rows {
        let mut r = Rows { open: vec![false; lens.len()], lens, rows: Vec::new() };
        r.show(|_| true);
        r
    }
    pub fn len(&self) -> usize {
        self.rows.len()
    }
    pub fn at(&self, row: usize) -> Option<(usize, usize)> {
        self.rows.get(row).map(|(g, l)| (*g as usize, *l as usize))
    }
    pub fn is_open(&self, group: usize) -> bool {
        self.open[group]
    }
    /// Only groups that pass. Open groups stay open.
    pub fn show(&mut self, pass: impl Fn(usize) -> bool) {
        self.rows = (0..self.lens.len()).filter(|g| pass(*g)).flat_map(|g| (0..=if self.open[g] { self.lens[g] } else { 0 }).map(move |l| (g as u32, l))).collect();
    }
    /// Opens or closes the group this row belongs to. None: nothing to do.
    pub fn set(&mut self, row: usize, open: bool) -> Option<Change> {
        let (group, line) = self.at(row)?;
        if self.open[group] == open {
            return None;
        }
        self.open[group] = open;
        let (at, n) = (row - line + 1, self.lens[group] as usize);
        if open {
            self.rows.splice(at..at, (1..=n as u32).map(|l| (group as u32, l)));
            Some(Change { at, added: n, removed: 0 })
        } else {
            self.rows.drain(at..at + n);
            Some(Change { at, added: 0, removed: n })
        }
    }
    /// The heading above a row.
    pub fn heading(&self, row: usize) -> usize {
        row - self.at(row).map_or(0, |(_, l)| l)
    }
}

/// A line below a set: a file, or another name of the file before it.
pub enum Item<'a> {
    File(&'a crate::files::Copy),
    Link(&'a Path),
}
pub fn lines(set: &crate::files::Set) -> u32 {
    set.files.iter().map(|f| 1 + f.hard_links.len() as u32).sum()
}
pub fn item(set: &crate::files::Set, line: usize) -> Option<Item<'_>> {
    let mut left = line.checked_sub(1)?;
    for f in &set.files {
        if left == 0 {
            return Some(Item::File(f));
        }
        if left <= f.hard_links.len() {
            return Some(Item::Link(&f.hard_links[left - 1]));
        }
        left -= f.hard_links.len() + 1;
    }
    None
}

/// Where the folders of a set differ. The parts they share at the start and at the end say nothing.
pub struct Apart {
    start: usize,
    end: usize,
    /// The copies do not all have the same name.
    pub names: bool,
}
impl Apart {
    pub fn of(set: &crate::files::Set) -> Apart {
        let all = || set.files.iter().flat_map(|f| std::iter::once(&f.path).chain(&f.hard_links));
        let first = &set.files[0].path;
        let names = all().any(|p| p.file_name() != first.file_name());
        let folders: Vec<String> = all().map(|p| folder(p)).collect();
        let first = pieces(&folders[0]);
        let same = |a: &str, b: &str| a.trim_end_matches(std::path::is_separator) == b.trim_end_matches(std::path::is_separator);
        let (mut start, mut end) = (first.len(), first.len());
        for f in &folders {
            let f = pieces(f);
            start = start.min(first.iter().zip(&f).take_while(|(a, b)| same(a, b)).count());
            end = end.min(first.iter().rev().zip(f.iter().rev()).take_while(|(a, b)| same(a, b)).count());
        }
        let shortest = folders.iter().map(|f| pieces(f).len()).min().unwrap_or(0);
        if folders.iter().any(|f| *f != folders[0]) {
            // Something always stands out, also when one folder is inside the other.
            start = start.min(shortest - 1);
            end = end.min(shortest - 1 - start);
        } else {
            end = 0;
        }
        Apart { start, end, names }
    }
    /// The folder of a copy: what is shared, what differs, what is shared again.
    pub fn split(&self, path: &Path) -> [String; 3] {
        let folder = folder(path);
        let all = pieces(&folder);
        let (start, end) = (self.start.min(all.len()), all.len() - self.end.min(all.len() - self.start.min(all.len())));
        [&all[..start], &all[start..end], &all[end..]].map(|p| upright(&p.concat()))
    }
}
fn folder(path: &Path) -> String {
    path.parent().map(text::show).unwrap_or_default()
}
fn pieces(folder: &str) -> Vec<&str> {
    folder.split_inclusive(std::path::is_separator).collect()
}

/// Whether some path of a set contains the text. Capital letters make no difference.
pub fn matcher(found: &Found, text: &str) -> impl Fn(usize) -> bool {
    let want = text.trim().to_lowercase();
    move |set| want.is_empty() || found.sets[set].files.iter().flat_map(|f| std::iter::once(&f.path).chain(&f.hard_links)).any(|p| text::exact(p).to_lowercase().contains(&want))
}

/// What was not compared, one group for each reason.
pub struct Reasons(pub Vec<(Why, Vec<Skipped>)>);
impl Reasons {
    pub fn of(found: &Found) -> Reasons {
        Reasons(found.by_reason().into_iter().map(|(why, list)| (why, list.into_iter().cloned().collect())).collect())
    }
}

/// Keeps the parts of a mixed name in their usual places. A name that starts with an Arabic or Hebrew letter would turn
/// the whole line around, with `.pdf` on the left, and two such folders next to each other would swap.
pub fn upright(text: &str) -> String {
    const MARK: char = '\u{200e}';
    if text.is_ascii() || !text.chars().any(|c| matches!(c, '\u{590}'..='\u{8ff}' | '\u{fb1d}'..='\u{fdff}' | '\u{fe70}'..='\u{fefc}' | '\u{10800}'..='\u{10fff}' | '\u{1e800}'..='\u{1efff}')) {
        return text.to_string();
    }
    let mut out = String::from(MARK);
    for c in text.chars() {
        out.push(c);
        if c == '/' || c == '\\' {
            out.push(MARK);
        }
    }
    out
}
/// Name and folder, ready for the screen.
pub fn parts(p: &Path) -> (String, String) {
    let folder = p.parent().map(|f| upright(&text::show(f))).unwrap_or_default();
    match p.file_name() {
        Some(n) => (upright(&text::show(Path::new(n))), folder),
        None => (text::show(&disk::plain(p)), folder),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{Copy, Set};
    fn copy(p: &str, links: &[&str]) -> Copy {
        Copy { path: p.into(), modified: 0, hard_links: links.iter().map(Into::into).collect() }
    }
    #[test]
    fn groups_open_and_close_in_place() {
        let mut r = Rows::new(vec![2, 3]);
        assert_eq!(r.len(), 2);
        assert_eq!(r.set(1, true), Some(Change { at: 2, added: 3, removed: 0 }));
        assert_eq!(r.set(0, true), Some(Change { at: 1, added: 2, removed: 0 }));
        assert_eq!((r.at(2), r.at(3), r.at(6)), (Some((0, 2)), Some((1, 0)), Some((1, 3))));
        assert_eq!(r.set(0, true), None);
        // From a line inside the group too.
        assert_eq!((r.heading(5), r.set(5, false)), (3, Some(Change { at: 4, added: 0, removed: 3 })));
        r.show(|g| g == 0);
        assert_eq!((r.len(), r.at(2)), (3, Some((0, 2))));
        r.show(|_| true);
        assert_eq!((r.len(), r.at(4)), (4, None));
    }
    #[test]
    fn hard_links_are_lines_of_their_own() {
        let set = Set { size: 1, files: vec![copy("a", &["a1", "a2"]), copy("b", &[])] };
        assert_eq!(lines(&set), 4);
        let names: Vec<String> = (1..=4).map(|n| match item(&set, n).unwrap() { Item::File(f) => format!("F{}", f.path.display()), Item::Link(p) => format!("L{}", p.display()) }).collect();
        assert_eq!(names, ["Fa", "La1", "La2", "Fb"]);
        assert!(item(&set, 0).is_none() && item(&set, 5).is_none());
    }
    #[test]
    fn the_filter_looks_at_every_path_of_a_set() {
        let found = Found { sets: vec![Set { size: 1, files: vec![copy("x/a", &[]), copy("Photos/b", &["y/linked"])] }, Set { size: 1, files: vec![copy("صور/لا إله.jpg", &[]), copy("c", &[])] }], ..Default::default() };
        let pass = |t: &str| (0..2).map(matcher(&found, t)).collect::<Vec<_>>();
        assert_eq!((pass("photos"), pass("LINKED"), pass(" لا إله "), pass(""), pass("zzz")), (vec![true, false], vec![true, false], vec![false, true], vec![true, true], vec![false, false]));
    }
    #[test]
    fn only_the_part_where_folders_differ_stands_out() {
        let split = |paths: &[&str]| {
            let set = Set { size: 1, files: paths.iter().map(|p| copy(&p.replace('/', std::path::MAIN_SEPARATOR_STR), &[])).collect() };
            let apart = Apart::of(&set);
            let all: Vec<String> = set.files.iter().map(|f| apart.split(&f.path).join("|").replace('\\', "/").replace('\u{200e}', "")).collect();
            (all, apart.names)
        };
        let of = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(split(&["/me/new/src/a", "/me/old/src/a"]), (of(&["/me/|new/|src", "/me/|old/|src"]), false));
        assert_eq!(split(&["/me/a", "/me/x/y/b"]), (of(&["/|me|", "/|me/x/y|"]), true));
        assert_eq!(split(&["/me/a", "/me/b"]), (of(&["/me||", "/me||"]), true));
        assert_eq!(split(&["/a", "/x/a"]), (of(&["|/|", "|/x|"]), false));
        assert_eq!(split(&["/صور/a", "/عمل/a", "/عمل/x/صور/a"]), (of(&["/|صور|", "/|عمل|", "/|عمل/x/صور|"]), false));
        // The same ending is not taken away when nothing would be left to stand out.
        assert_eq!(split(&["/m/t/m/a", "/m/m/a"]), (of(&["/m/|t/m|", "/m/|m|"]), false));
    }
    #[test]
    fn arabic_names_keep_their_ending_on_the_right() {
        assert_eq!(upright("a b.pdf"), "a b.pdf");
        assert_eq!(upright("تقرير.pdf"), "\u{200e}تقرير.pdf");
        assert_eq!(upright("C:\\صور\\لا"), "\u{200e}C:\\\u{200e}صور\\\u{200e}لا");
    }
}
