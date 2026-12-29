use anyhow::{Context, Result, bail};
use clap::Parser;
use copyof::compare::{Report, Verdict, find};
use copyof::files::{self, Found, Options, Why};
use copyof::same::{Stage, Watch};
use copyof::text::{count, human, show, size};
use copyof::tree::{Odd, Tree};
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

/// Find folders that are old or partial copies of another folder, and what only they hold.
/// With --files, find duplicate files instead.
/// It only reads. It never deletes or changes anything.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Folders or drives to look in. Copies are found inside and between them.
    #[arg(default_value = ".")]
    dirs: Vec<PathBuf>,
    /// Find duplicate files: the same content, whatever they are called
    #[arg(long)]
    files: bool,
    /// With --files: look in the entire system, that is every local drive
    #[arg(long, conflicts_with = "dirs")]
    all: bool,
    /// Ignore folders smaller than this, such as 500K, 20M or 1G. With --files, ignore smaller files
    /// [default: 100K, or with --files every file that is not empty]
    #[arg(long, value_parser = size, value_name = "SIZE")]
    min: Option<u64>,
    /// With --files: leave out this path, or everything with this name (* and ? work). Can be repeated
    #[arg(long, requires = "files", value_name = "PATH OR NAME")]
    exclude: Vec<String>,
    /// With --files: also look in system and program folders and in the trash
    #[arg(long, requires = "files")]
    include_system: bool,
    /// With --files: also look in build folders such as node_modules, and in .git
    #[arg(long, requires = "files")]
    include_build: bool,
    /// With --files: print every set, not only the first 20
    #[arg(long, requires = "files")]
    full: bool,
    /// Open the window instead
    #[arg(long, exclusive = true)]
    ui: bool,
    /// Print everything as JSON, with full lists
    #[arg(long)]
    json: bool,
}

fn names(out: &mut impl Write, title: &str, list: &[PathBuf]) -> std::io::Result<()> {
    if list.is_empty() {
        return Ok(());
    }
    writeln!(out, "    {} {title}", list.len())?;
    for p in list.iter().take(5) {
        writeln!(out, "      {}", show(p))?;
    }
    if list.len() > 5 {
        writeln!(out, "      and {} more (--json lists all)", list.len() - 5)?;
    }
    Ok(())
}

fn print(out: &mut impl Write, r: &Report) -> std::io::Result<()> {
    writeln!(out, "\n{}  ({}, {} files)", show(&r.folder), human(r.bytes), r.files)?;
    let there = show(&r.copy_of);
    match r.verdict {
        Verdict::Safe if r.identical => writeln!(out, "  CAN GO: every file is also in {there}, and the other way round. Keep one of the two.")?,
        Verdict::Safe => writeln!(out, "  CAN GO: every file is also in {there}")?,
        Verdict::Look => writeln!(out, "  LOOK FIRST: every file compared is also in {there}, but see below")?,
        Verdict::Spread => writeln!(out, "  LOOK FIRST: no file is only here, but {there} has just {} of {}", r.in_copy, r.files)?,
        Verdict::Unique => writeln!(out, "  KEEP: {} of {} files are also in {there}, but some things are only here", r.in_copy, r.files)?,
    }
    names(out, "changed, the other folder has a newer version:", &r.other_is_newer)?;
    names(out, "changed, THIS folder has the newer version:", &r.this_is_newer)?;
    names(out, "changed, both have the same date:", &r.differs)?;
    names(out, "missing in the other folder:", &r.missing)?;
    if !r.elsewhere.is_empty() {
        writeln!(out, "    {} not in that folder, but in another place:", r.elsewhere.len())?;
        for (a, b) in r.elsewhere.iter().take(3) {
            writeln!(out, "      {} = {}", show(a), show(b))?;
        }
        if r.elsewhere.len() > 3 {
            writeln!(out, "      and {} more (--json lists all)", r.elsewhere.len() - 3)?;
        }
    }
    for l in &r.look {
        writeln!(out, "    ! {l}")?;
    }
    for n in &r.notes {
        writeln!(out, "    note: {n}")?;
    }
    Ok(())
}

fn run() -> Result<()> {
    let args = Args::parse();
    if args.ui {
        let window = std::env::current_exe()?.with_file_name(format!("copyof-ui{}", std::env::consts::EXE_SUFFIX));
        std::process::Command::new(&window).spawn().with_context(|| format!("cannot start {}. It is missing when copyof was built without the window", show(&window)))?;
        return Ok(());
    }
    if args.files {
        return duplicates(args);
    }
    if args.all {
        bail!("--all looks for duplicate files, so it needs --files: copyof --files --all\nTo compare folders, name them: copyof ~/Projects ~/Downloads");
    }
    let min = args.min.unwrap_or(100 << 10);
    let tree = Tree::read(&args.dirs).context("cannot open a folder you named")?;
    let reports = find(&tree, min);
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    if args.json {
        serde_json::to_writer_pretty(&mut out, &serde_json::json!({ "folders": reports, "could_not_read": unread(&tree) }))?;
        writeln!(out)?;
        out.flush()?;
        return Ok(());
    }
    writeln!(out, "Compared {} files in {} folders.", tree.files.len(), tree.dirs.len())?;
    let bad = unread(&tree);
    if !bad.is_empty() {
        writeln!(out, "{} files or folders could not be read, so they count as not copied.", bad.len())?;
    }
    if reports.is_empty() {
        writeln!(out, "No folder of {} or more is a copy of another one.", human(min))?;
    }
    for r in &reports {
        print(&mut out, r)?;
    }
    let sum = |v: Verdict| reports.iter().filter(|r| r.verdict == v).map(|r| r.bytes - r.linked_bytes).sum::<u64>();
    let count = |v: Verdict| reports.iter().filter(|r| r.verdict == v).count();
    if !reports.is_empty() {
        writeln!(
            out,
            "\n{} can go (up to {}), {} need a look (up to {}), {} hold something of their own.",
            count(Verdict::Safe),
            human(sum(Verdict::Safe)),
            count(Verdict::Look) + count(Verdict::Spread),
            human(sum(Verdict::Look) + sum(Verdict::Spread)),
            count(Verdict::Unique)
        )?;
        writeln!(out, "Nothing was deleted. After deleting something, run this again before deleting more.")?;
    }
    out.flush()?;
    Ok(())
}

const SETS: usize = 20;
const PATHS: usize = 10;

fn duplicates(args: Args) -> Result<()> {
    let options = Options { places: args.dirs, whole: args.all, min: args.min.unwrap_or(1), exclude: args.exclude, system: args.include_system, build: args.include_build };
    let watch = Watch::default();
    let over = AtomicBool::new(false);
    let found = std::thread::scope(|s| {
        if std::io::stderr().is_terminal() {
            s.spawn(|| progress(&watch, &over));
        }
        let found = files::find(&options, &watch);
        over.store(true, Relaxed);
        found
    })?
    .context("cancelled")?;
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    if args.json {
        found.json(&mut out)?;
        writeln!(out)?;
    } else {
        print_files(&mut out, &found, args.full)?;
    }
    out.flush()?;
    Ok(())
}

/// One line that keeps changing.
fn progress(watch: &Watch, over: &AtomicBool) {
    let mut width = 0;
    let mut line = |text: String| {
        let n = text.chars().count();
        // Spaces wipe what is left of a longer line. An old Windows console does not know the codes for it.
        eprint!("\r{text}{}", " ".repeat(width.max(n) - n));
        width = n;
    };
    while !over.load(Relaxed) {
        let (done, total) = (watch.done.load(Relaxed), watch.total.load(Relaxed));
        line(match watch.stage() {
            Stage::Listing => format!("Listing files: {}", count(watch.listed.load(Relaxed))),
            Stage::Starts => format!("Comparing the start of {} of {} files", count(done), count(total)),
            Stage::Contents => format!("Comparing contents: {} of {}", human(done), human(total)),
            Stage::Checking => "Checking that nothing changed".into(),
        });
        std::thread::sleep(Duration::from_millis(100));
    }
    line(String::new());
    eprint!("\r");
}

fn print_files(out: &mut impl Write, found: &Found, full: bool) -> std::io::Result<()> {
    let (sets, paths) = if full { (usize::MAX, usize::MAX) } else { (SETS, PATHS) };
    for set in found.sets.iter().take(sets) {
        writeln!(out, "{} wasted: {} files of {} each", human(set.wasted()), count(set.files.len() as u64), human(set.size))?;
        for file in set.files.iter().take(paths) {
            writeln!(out, "  {}", show(&file.path))?;
            for link in file.hard_links.iter().take(paths) {
                writeln!(out, "    the same file again (hard link): {}", show(link))?;
            }
            if file.hard_links.len() > paths {
                writeln!(out, "    and {} more hard links", count((file.hard_links.len() - paths) as u64))?;
            }
        }
        if set.files.len() > paths {
            writeln!(out, "  and {} more (--full lists all)", count((set.files.len() - paths) as u64))?;
        }
        writeln!(out)?;
    }
    if found.sets.len() > sets {
        writeln!(out, "and {} more sets that waste less (--full lists all)\n", count((found.sets.len() - sets) as u64))?;
    }
    if found.sets.is_empty() {
        writeln!(out, "No duplicate files.")?;
    } else {
        let files: usize = found.sets.iter().map(|s| s.files.len()).sum();
        let n = found.sets.len() as u64;
        writeln!(out, "{} {} of equal files, {} files in all. Keeping one of each would free {}.", count(n), if n == 1 { "set" } else { "sets" }, count(files as u64), human(found.wasted()))?;
    }
    writeln!(out, "Compared {} files in {} folders. Ignored {} empty and {} smaller ones.", count(found.files), count(found.folders), count(found.empty), count(found.small))?;
    let reasons = found.by_reason();
    if !reasons.contains_key(&Why::Unreadable) {
        writeln!(out, "Everything that was looked at could be read.")?;
    }
    if !reasons.is_empty() {
        writeln!(out, "Not compared:")?;
    }
    for (why, list) in &reasons {
        let some: Vec<String> = list.iter().take(3).map(|s| show(&s.path)).collect();
        let more = if list.len() > 3 { format!(" and {} more", count(list.len() as u64 - 3)) } else { String::new() };
        let hint = match why {
            Why::System | Why::Trash => " (--include-system looks there)",
            Why::Build | Why::Git => " (--include-build looks there)",
            _ => "",
        };
        writeln!(out, "  {} {}{hint}: {}{more}", count(list.len() as u64), why.label(), some.join(", "))?;
    }
    writeln!(out, "Nothing was changed.")?;
    Ok(())
}

fn unread(tree: &Tree) -> Vec<&Path> {
    tree.skipped.iter().filter(|s| s.kind == Odd::Unreadable).map(|s| s.path.as_path()).collect()
}

fn pipe_closed(e: &anyhow::Error) -> bool {
    let kind = e.downcast_ref::<std::io::Error>().map(|e| e.kind()).or(e.downcast_ref::<serde_json::Error>().and_then(|e| e.io_error_kind()));
    kind == Some(std::io::ErrorKind::BrokenPipe)
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        // `copyof | head` closes the pipe early.
        Err(e) if pipe_closed(&e) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("copyof: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}
