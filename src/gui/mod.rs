//! The window: what the buttons do, and what is on the screen while a search runs and after it.
mod reveal;
mod rows;
slint::include_modules!();

use crate::files::{self, Found, Options, Why};
use crate::same::{Stage, Watch};
use crate::text::{self, count, day, human};
use rows::{Apart, Item, Reasons, Rows, parts, upright};
use slint::{ComponentHandle, Model, ModelNotify, ModelRc, ModelTracker, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

/// What the choices of "Smallest file" stand for.
const SMALLEST: [u64; 6] = [1, 100 << 10, 1 << 20, 10 << 20, 100 << 20, 1 << 30];

/// A list on the screen asks for one row at a time, so only rows in sight are ever put into words.
struct List<T: 'static, L: 'static> {
    rows: RefCell<Rows>,
    notify: ModelNotify,
    data: T,
    /// The group, the line in it (0 is its heading), and whether the group is open.
    line: fn(&T, usize, usize, bool) -> L,
}
impl<T: 'static, L: 'static> Model for List<T, L> {
    type Data = L;
    fn row_count(&self) -> usize {
        self.rows.borrow().len()
    }
    fn row_data(&self, row: usize) -> Option<L> {
        let rows = self.rows.borrow();
        let (group, line) = rows.at(row)?;
        Some((self.line)(&self.data, group, line, rows.is_open(group)))
    }
    fn model_tracker(&self) -> &dyn ModelTracker {
        &self.notify
    }
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
impl<T: 'static, L: 'static> List<T, L> {
    fn new(data: T, lens: Vec<u32>, line: fn(&T, usize, usize, bool) -> L) -> Rc<Self> {
        Rc::new(List { rows: RefCell::new(Rows::new(lens)), notify: ModelNotify::default(), data, line })
    }
    fn at(&self, row: i32) -> Option<(usize, usize)> {
        self.rows.borrow().at(usize::try_from(row).ok()?)
    }
    /// Opens or closes. On a line inside a group, closing means the group. Returns the row to go to.
    fn set(&self, row: usize, open: Option<bool>) -> usize {
        let (heading, change) = {
            let mut rows = self.rows.borrow_mut();
            let Some((group, line)) = rows.at(row) else { return row };
            let open = open.unwrap_or(line == 0 && !rows.is_open(group));
            if open && line > 0 {
                return row;
            }
            (rows.heading(row), rows.set(row, open))
        };
        if let Some(c) = change {
            if c.added > 0 {
                self.notify.row_added(c.at, c.added);
            } else {
                self.notify.row_removed(c.at, c.removed);
            }
            self.notify.row_changed(heading);
        }
        heading
    }
    fn show(&self, pass: impl Fn(usize) -> bool) {
        self.rows.borrow_mut().show(pass);
        self.notify.reset();
    }
}

fn copies(n: usize) -> String {
    format!("{} copies", count(n as u64))
}
fn set_line(found: &Rc<Found>, group: usize, _line: usize, _open: bool) -> SetLine {
    let set = &found.sets[group];
    // The first one wastes the most.
    let share = set.wasted() as f32 / found.sets[0].wasted() as f32;
    SetLine { name: parts(&set.files[0].path).0.into(), copies: copies(set.files.len()).into(), wasted: human(set.wasted()).into(), share }
}
/// The set on the right side, and how its copies are told apart.
struct Chosen {
    found: Rc<Found>,
    set: usize,
    apart: Apart,
}
fn copy_line(c: &Chosen, copy: usize, _line: usize, _open: bool) -> CopyLine {
    let set = &c.found.sets[c.set];
    let (path, date, link) = match rows::item(set, copy) {
        Some(Item::File(f)) => (f.path.as_path(), day(f.modified), false),
        Some(Item::Link(p)) => (p, String::new(), true),
        None => return CopyLine::default(),
    };
    let [before, differs, after] = c.apart.split(path);
    let name = if c.apart.names { parts(path).0 } else { String::new() };
    CopyLine { before: before.into(), differs: differs.into(), after: after.into(), name: name.into(), date: date.into(), link }
}
fn skipped_line(reasons: &Reasons, group: usize, line: usize, open: bool) -> SkippedLine {
    let (why, list) = &reasons.0[group];
    if line == 0 {
        let note = match why {
            Why::System | Why::Trash | Why::Build | Why::Git => "a new search can include them",
            _ => "",
        };
        let mut label = why.label().to_string();
        label[..1].make_ascii_uppercase();
        return SkippedLine { heading: true, open, name: label.into(), place: "".into(), note: note.into(), count: count(list.len() as u64).into() };
    }
    let (name, place) = parts(&list[line - 1].path);
    SkippedLine { heading: false, open, name: name.into(), place: place.into(), note: "".into(), count: "".into() }
}

type Answer = anyhow::Result<Option<Found>>;
/// A list the window shows at the moment.
type Shown<L> = RefCell<Option<Rc<L>>>;
#[derive(Default)]
struct State {
    places: Rc<VecModel<SharedString>>,
    paths: RefCell<Vec<PathBuf>>,
    running: RefCell<Option<(Arc<Watch>, mpsc::Receiver<Answer>)>>,
    timer: Timer,
    found: RefCell<Rc<Found>>,
    sets: Shown<List<Rc<Found>, SetLine>>,
    copies: Shown<List<Chosen, CopyLine>>,
    skipped: Shown<List<Reasons, SkippedLine>>,
    started: Cell<Option<Instant>>,
}

pub struct Gui {
    pub window: MainWindow,
    state: Rc<State>,
}
impl Gui {
    pub fn new() -> Result<Gui, slint::PlatformError> {
        let state = Rc::new(State::default());
        Ok(Gui { window: open(&state)?, state })
    }
    pub fn add_place(&self, path: &Path) {
        add_place(&self.state, path);
    }
    /// Puts a result on the screen without a search, for screenshots.
    pub fn show(&self, found: Found) {
        clear(&self.window, &self.state);
        show_found(&self.window, &self.state, found);
        self.window.set_phase(Phase::Done);
    }
    pub fn show_progress(&self, watch: &Watch) {
        self.window.set_phase(Phase::Working);
        show_progress(&self.window, watch);
    }
}

fn open(state: &Rc<State>) -> Result<MainWindow, slint::PlatformError> {
    let window = MainWindow::new()?;
    window.set_entire_note(if cfg!(windows) { "Every local drive. USB and network drives only when you choose them." } else { "Every local disk that is mounted. Network drives only when you choose them." }.into());
    window.set_places(ModelRc::from(state.places.clone()));
    // Every callback gets the window and the state. The window is held weakly, or it would keep itself alive.
    macro_rules! on {
        ($name:ident, |$w:ident, $s:ident $(, $arg:ident)*| $body:expr) => {
            window.$name({
                let (weak, $s) = (window.as_weak(), state.clone());
                move |$($arg),*| {
                    let $w = weak.unwrap();
                    $body
                }
            })
        };
    }
    on!(on_add_place, |w, s| {
        let s = s.clone();
        dialog(&w, async move |w: MainWindow| {
            let picked = rfd::AsyncFileDialog::new().set_title("Choose folders or drives").set_parent(&w.window().window_handle()).pick_folders().await;
            picked.into_iter().flatten().for_each(|f| add_place(&s, f.path()));
        })
    });
    on!(on_remove_place, |_w, s, i| {
        s.places.remove(i as usize);
        s.paths.borrow_mut().remove(i as usize);
    });
    on!(on_begin, |w, s| start(&w, &s));
    on!(on_stop, |w, s| if let Some((watch, _)) = &*s.running.borrow() {
        watch.cancel();
        w.set_phase(Phase::Stopping);
    });
    on!(on_back, |w, s| {
        clear(&w, &s);
        w.set_phase(Phase::Ready);
    });
    on!(on_filter_changed, |w, s, text| if let Some(list) = &*s.sets.borrow() {
        list.show(rows::matcher(&list.data, &text));
        w.set_current_set(if list.row_count() > 0 { 0 } else { -1 });
        show_set(&w, &s);
    });
    on!(on_set_moved, |w, s| show_set(&w, &s));
    on!(on_skipped_moved, |w, s| show_skipped(&w, &s));
    on!(on_skipped_fold, |w, s, row, open| fold(&w, &s, row, Some(open)));
    on!(on_skipped_toggle, |w, s, row| fold(&w, &s, row, None));
    on!(on_show_in_folder, |w, s, row| if let Some(Err(e)) = path_at(&w, &s, row).as_deref().map(reveal::reveal) {
        w.set_notice(format!("Could not open the folder: {e}").into());
    });
    on!(on_copy_path, |w, s, row| if let Some(path) = path_at(&w, &s, row) {
        w.invoke_to_clipboard(text::exact(&path).into());
        w.set_notice("The path was copied.".into());
    });
    on!(on_export, |w, s| {
        let found = s.found.borrow().clone();
        dialog(&w, async move |w: MainWindow| {
            let picked = rfd::AsyncFileDialog::new()
                .set_title("Save the result")
                .set_file_name("duplicates.csv")
                .add_filter("Table (CSV)", &["csv"])
                .add_filter("Everything (JSON)", &["json"])
                .set_parent(&w.window().window_handle())
                .save_file()
                .await;
            if let Some(file) = picked {
                w.set_notice(match export(&found, file.path()) {
                    Ok(()) => format!("Saved as {}", text::show(file.path())),
                    Err(e) => format!("Could not save: {e:#}"),
                }.into());
            }
        })
    });
    Ok(window)
}

/// Runs a system dialog without stopping the window.
fn dialog<F: Future<Output = ()> + 'static>(w: &MainWindow, work: impl FnOnce(MainWindow) -> F + 'static) {
    let w = w.clone_strong();
    // This only fails when the window is already closing.
    let _ = slint::spawn_local(async move { work(w).await });
}

fn add_place(s: &State, path: &Path) {
    let mut paths = s.paths.borrow_mut();
    if !paths.iter().any(|p| p == path) {
        paths.push(path.to_path_buf());
        s.places.push(upright(&text::show(path)).into());
    }
}

fn start(w: &MainWindow, s: &Rc<State>) {
    let options = Options {
        places: s.paths.borrow().clone(),
        whole: w.get_entire_system(),
        min: SMALLEST[w.get_smallest().clamp(0, 5) as usize],
        exclude: Vec::new(),
        system: w.get_with_system(),
        build: w.get_with_build(),
    };
    let watch = Arc::new(Watch::default());
    let (send, receive) = mpsc::channel();
    let theirs = watch.clone();
    std::thread::spawn(move || {
        // Nobody listens any more when the window was closed.
        let _ = send.send(files::find(&options, &theirs));
    });
    *s.running.borrow_mut() = Some((watch, receive));
    s.started.set(Some(Instant::now()));
    clear(w, s);
    w.set_phase(Phase::Working);
    show_progress(w, &Watch::default());
    let (weak, state) = (w.as_weak(), Rc::downgrade(s));
    s.timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        if let (Some(w), Some(s)) = (weak.upgrade(), state.upgrade()) {
            tick(&w, &s);
        }
    });
}

fn tick(w: &MainWindow, s: &Rc<State>) {
    let answer = match &*s.running.borrow() {
        None => return,
        Some((watch, answer)) => match answer.try_recv() {
            Err(mpsc::TryRecvError::Empty) => return show_progress(w, watch),
            Ok(a) => a,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("the search stopped by itself, which is a mistake in this program")),
        },
    };
    s.timer.stop();
    *s.running.borrow_mut() = None;
    match answer {
        Ok(Some(found)) => {
            show_found(w, s, found);
            w.set_phase(Phase::Done);
        }
        Ok(None) => w.set_phase(Phase::Stopped),
        Err(e) => {
            w.set_trouble(format!("{e:#}").into());
            w.set_phase(Phase::Failed);
        }
    }
}

fn show_progress(w: &MainWindow, watch: &Watch) {
    let (done, total, listed) = (watch.done.load(Relaxed), watch.total.load(Relaxed), watch.listed.load(Relaxed));
    let (stage, known, now) = match watch.stage() {
        Stage::Listing => ("Listing files", false, String::new()),
        Stage::Starts => ("Comparing how files of equal size begin", true, format!("{} of {} files. ", count(done), count(total))),
        Stage::Contents => ("Comparing whole files", true, format!("{} of {}. ", human(done), human(total))),
        Stage::Checking => ("Checking that nothing changed meanwhile", true, String::new()),
    };
    w.set_stage(stage.into());
    w.set_progress(if known && total > 0 { done as f32 / total as f32 } else { -1.0 });
    w.set_numbers(format!("{now}{} files looked at, {} read.", count(listed), human(watch.read.load(Relaxed))).into());
}

fn clear(w: &MainWindow, s: &State) {
    *s.sets.borrow_mut() = None;
    *s.skipped.borrow_mut() = None;
    *s.found.borrow_mut() = Rc::default();
    w.set_sets(ModelRc::default());
    w.set_skipped(ModelRc::default());
    w.set_filter("".into());
    w.set_notice("".into());
    w.set_show_skipped(false);
    w.set_current_set(-1);
    w.set_current_skipped(-1);
    show_set(w, s);
    show_skipped(w, s);
}

fn show_found(w: &MainWindow, s: &State, found: Found) {
    let found = Rc::new(found);
    let files: usize = found.sets.iter().map(|x| x.files.len()).sum();
    w.set_set_count(found.sets.len() as i32);
    w.set_total(if found.sets.is_empty() { "No duplicates".into() } else { format!("{} could be freed", human(found.wasted())).into() });
    let sets = match found.sets.len() {
        0 => String::new(),
        n => format!("{} {}, {} files in them. ", count(n as u64), if n == 1 { "set" } else { "sets" }, count(files as u64)),
    };
    let ignored: Vec<String> = [(found.empty, "empty"), (found.small, "smaller")].iter().filter(|(n, _)| *n > 0).map(|(n, what)| format!("{} {what} ignored", count(*n))).collect();
    let ignored = if ignored.is_empty() { String::new() } else { format!(", {}", ignored.join(", ")) };
    let took = s.started.get().map(|t| format!(" It took {}.", duration(t.elapsed().as_secs()))).unwrap_or_default();
    w.set_summary(format!("{sets}{} compared{ignored}.{took}", count(found.files)).into());
    w.set_skipped_count(found.skipped.len() as i32);
    w.set_skipped_title(format!("Not compared: {}", count(found.skipped.len() as u64)).into());
    let list = List::new(found.clone(), vec![0; found.sets.len()], set_line);
    w.set_sets(ModelRc::from(list.clone()));
    w.set_current_set(if found.sets.is_empty() { -1 } else { 0 });
    *s.sets.borrow_mut() = Some(list);
    let reasons = Reasons::of(&found);
    let lens = reasons.0.iter().map(|(_, l)| l.len() as u32).collect();
    let list = List::new(reasons, lens, skipped_line);
    w.set_skipped(ModelRc::from(list.clone()));
    *s.skipped.borrow_mut() = Some(list);
    *s.found.borrow_mut() = found;
    show_set(w, s);
    show_skipped(w, s);
}

/// Puts the current set on the right side.
fn show_set(w: &MainWindow, s: &State) {
    let set = s.sets.borrow().as_ref().and_then(|l| Some((l.data.clone(), l.at(w.get_current_set())?.0)));
    w.set_current_copy(-1);
    let Some((found, set)) = set else {
        *s.copies.borrow_mut() = None;
        w.set_copies(ModelRc::default());
        w.set_set_name("".into());
        return;
    };
    let one = &found.sets[set];
    w.set_set_name(parts(&one.files[0].path).0.into());
    w.set_set_note(format!("{} of {} each. Keeping one would free {}.", copies(one.files.len()), human(one.size), human(one.wasted())).into());
    let apart = Apart::of(one);
    // Here every copy is a heading without lines, and the numbers start at 1 as in `rows::item`.
    let n = rows::lines(one) as usize;
    let list = List::new(Chosen { found: found.clone(), set, apart }, vec![0; n], |c, copy, line, open| copy_line(c, copy + 1, line, open));
    w.set_copies(ModelRc::from(list.clone()));
    *s.copies.borrow_mut() = Some(list);
}

/// Shows the full path of the current one below the list, and why it was not compared.
fn show_skipped(w: &MainWindow, s: &State) {
    let picked = s.skipped.borrow().as_ref().and_then(|l| {
        let (group, line) = l.at(w.get_current_skipped())?;
        let (why, list) = &l.data.0[group];
        let one = list.get(line.checked_sub(1)?)?;
        Some((upright(&text::show(&one.path)), one.detail.as_deref().unwrap_or(why.label()).to_string()))
    });
    let (path, note) = picked.unwrap_or_default();
    w.set_skipped_path(path.into());
    w.set_skipped_note(note.into());
}

/// The path of a copy, or of what is chosen among the things not compared when the row is below 0.
fn path_at(w: &MainWindow, s: &State, row: i32) -> Option<PathBuf> {
    if row < 0 {
        let list = s.skipped.borrow();
        let list = list.as_ref()?;
        let (group, line) = list.at(w.get_current_skipped())?;
        return Some(list.data.0[group].1.get(line.checked_sub(1)?)?.path.clone());
    }
    let list = s.copies.borrow();
    let chosen = &list.as_ref()?.data;
    Some(match rows::item(&chosen.found.sets[chosen.set], row as usize + 1)? {
        Item::File(f) => f.path.clone(),
        Item::Link(p) => p.to_path_buf(),
    })
}

fn fold(w: &MainWindow, s: &State, row: i32, open: Option<bool>) {
    if let (Some(l), Ok(row)) = (&*s.skipped.borrow(), usize::try_from(row)) {
        w.set_current_skipped(l.set(row, open) as i32);
    }
    show_skipped(w, s);
}

fn duration(seconds: u64) -> String {
    match (seconds / 3600, seconds / 60 % 60, seconds % 60) {
        (0, 0, s) => format!("{s} s"),
        (0, m, s) => format!("{m} min {s} s"),
        (h, m, _) => format!("{h} h {m} min"),
    }
}

fn export(found: &Found, to: &Path) -> anyhow::Result<()> {
    use std::io::Write;
    let mut out = std::io::BufWriter::new(std::fs::File::create(to)?);
    if to.extension().is_some_and(|e| e.eq_ignore_ascii_case("json")) {
        found.json(&mut out)?;
    } else {
        csv(found, &mut out)?;
    }
    Ok(out.flush()?)
}
fn csv(found: &Found, out: &mut impl std::io::Write) -> std::io::Result<()> {
    let quoted = |p: &Path| format!("\"{}\"", text::exact(p).replace('"', "\"\""));
    // The mark at the start tells Excel that this is Unicode, or it would garble Arabic names.
    write!(out, "\u{feff}set,size,modified,path,hard link of\r\n")?;
    for (n, set) in found.sets.iter().enumerate() {
        for f in &set.files {
            write!(out, "{},{},{},{},\r\n", n + 1, set.size, day(f.modified), quoted(&f.path))?;
            for l in &f.hard_links {
                write!(out, "{},{},{},{},{}\r\n", n + 1, set.size, day(f.modified), quoted(l), quoted(&f.path))?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::{Copy, Set};
    #[test]
    fn the_result_can_be_saved() {
        let dir = tempfile::tempdir().unwrap();
        let file = |p: &str, links: &[&str]| Copy { path: p.into(), modified: 0, hard_links: links.iter().map(Into::into).collect() };
        let found = Found { sets: vec![Set { size: 3, files: vec![file("a \"b\", c", &["x"]), file("تقرير", &[])] }], ..Default::default() };
        export(&found, &dir.path().join("r.csv")).unwrap();
        let text = std::fs::read_to_string(dir.path().join("r.csv")).unwrap();
        let lines: Vec<String> = text.lines().map(|l| l.replace(&day(0), "T")).collect();
        assert_eq!(lines, ["\u{feff}set,size,modified,path,hard link of", "1,3,T,\"a \"\"b\"\", c\",", "1,3,T,\"x\",\"a \"\"b\"\", c\"", "1,3,T,\"تقرير\","]);
        export(&found, &dir.path().join("r.JSON")).unwrap();
        let json: serde_json::Value = serde_json::from_reader(std::fs::File::open(dir.path().join("r.JSON")).unwrap()).unwrap();
        assert_eq!(json["sets"][0]["files"][1]["path"], "تقرير");
        assert!(export(&found, &dir.path().join("no folder/r.csv")).is_err());
        assert_eq!([duration(5), duration(75), duration(3720)], ["5 s", "1 min 15 s", "1 h 2 min"]);
    }
}
