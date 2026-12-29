use anyhow::{Context, Result, bail};
use clap::Parser;
use copyof::compare::{Report, Verdict, find, show};
use copyof::tree::{Odd, Tree};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Find folders that are old or partial copies of another folder, and what only they hold.
/// It only reads. It never deletes or changes anything.
#[derive(Parser)]
#[command(version)]
struct Args {
    /// Folders to look in. Copies are found inside and between them.
    #[arg(default_value = ".")]
    dirs: Vec<PathBuf>,
    /// Ignore folders smaller than this, such as 500K, 20M or 1G
    #[arg(long, default_value = "100K", value_parser = size)]
    min: u64,
    /// Print everything as JSON, with full lists
    #[arg(long)]
    json: bool,
}

fn size(text: &str) -> Result<u64> {
    let t = text.trim().to_uppercase();
    let t = t.trim_end_matches('B').trim_end_matches('I');
    let (digits, unit) = match t.chars().last() {
        Some('K') => (&t[..t.len() - 1], 1u64 << 10),
        Some('M') => (&t[..t.len() - 1], 1 << 20),
        Some('G') => (&t[..t.len() - 1], 1 << 30),
        _ => (t, 1),
    };
    let n: f64 = digits.trim().parse().context("use a size such as 500K, 20M or 1G")?;
    if !(n >= 0.0 && n.is_finite()) {
        bail!("use a size such as 500K, 20M or 1G");
    }
    Ok((n * unit as f64) as u64)
}
fn human(bytes: u64) -> String {
    let (mut n, mut unit) = (bytes as f64, "B");
    for next in ["KB", "MB", "GB", "TB"] {
        if n < 1024.0 {
            break;
        }
        (n, unit) = (n / 1024.0, next);
    }
    if unit == "B" || n >= 100.0 { format!("{n:.0} {unit}") } else { format!("{n:.1} {unit}") }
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
    let tree = Tree::read(&args.dirs).context("cannot open a folder you named")?;
    let reports = find(&tree, args.min);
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
        writeln!(out, "No folder of {} or more is a copy of another one.", human(args.min))?;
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
fn unread(tree: &Tree) -> Vec<&Path> {
    tree.skipped.iter().filter(|s| s.kind == Odd::Unreadable).map(|s| s.path.as_path()).collect()
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        // `copyof | head` closes the pipe early.
        Err(e) if e.downcast_ref::<std::io::Error>().is_some_and(|e| e.kind() == std::io::ErrorKind::BrokenPipe) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("copyof: {e:#}");
            std::process::ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sizes() {
        assert_eq!(size("500K").unwrap(), 512_000);
        assert_eq!(size("1.5 GiB").unwrap(), 1_610_612_736);
        assert_eq!(size("7").unwrap(), 7);
        assert!(size("-1").is_err() && size("big").is_err() && size("").is_err());
        assert_eq!(human(1536), "1.5 KB");
    }
}
