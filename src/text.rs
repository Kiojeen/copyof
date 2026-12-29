//! Paths, sizes and dates the way people read and write them.
use crate::disk;
use anyhow::{Context, Result, bail};
use std::path::{Path, PathBuf};

/// A path safe to print: a file name may hold line breaks or terminal codes.
pub fn show(p: &Path) -> String {
    exact(p).chars().map(|c| if c.is_control() { '\u{fffd}' } else { c }).collect()
}
/// For JSON, which has its own way to write odd characters. Only a name that is not valid Unicode comes out changed.
pub fn exact(p: &Path) -> String {
    disk::plain(p).to_string_lossy().into_owned()
}

/// Reads sizes such as 500K, 20M or 1.5G.
pub fn size(text: &str) -> Result<u64> {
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
pub fn human(bytes: u64) -> String {
    let (mut n, mut unit) = (bytes as f64, "B");
    for next in ["KB", "MB", "GB", "TB"] {
        if n < 1024.0 {
            break;
        }
        (n, unit) = (n / 1024.0, next);
    }
    if unit == "B" || n >= 100.0 { format!("{n:.0} {unit}") } else { format!("{n:.1} {unit}") }
}
/// 1234567 becomes 1,234,567.
pub fn count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// Nanoseconds since 1970 as local time, for people.
pub fn day(time: i64) -> String {
    jiff::Timestamp::from_nanosecond(time.into()).map(|t| t.to_zoned_datetime(jiff::tz::TimeZone::system()).strftime("%Y-%m-%d %H:%M").to_string()).unwrap_or_default()
}
/// The same as UTC, for programs.
pub fn utc(time: i64) -> String {
    jiff::Timestamp::from_nanosecond(time.into()).map(|t| t.to_string()).unwrap_or_default()
}

pub(crate) fn path<S: serde::Serializer>(p: &Path, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&exact(p))
}
pub(crate) fn paths<S: serde::Serializer>(list: &[PathBuf], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(list.iter().map(|p| exact(p)))
}
pub(crate) fn pairs<S: serde::Serializer>(list: &[(PathBuf, PathBuf)], s: S) -> Result<S::Ok, S::Error> {
    s.collect_seq(list.iter().map(|(a, b)| (exact(a), exact(b))))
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
    #[test]
    fn counts_and_dates() {
        assert_eq!([count(0), count(999), count(1000), count(1_234_567)], ["0", "999", "1,000", "1,234,567"]);
        assert_eq!(utc(1_700_000_000_000_000_000), "2023-11-14T22:13:20Z");
        assert_eq!(day(i64::MIN).len(), 16);
    }
    #[test]
    fn a_name_cannot_control_the_terminal() {
        assert_eq!(show(Path::new("a\u{1b}[2Jb\nc تقرير")), "a\u{fffd}[2Jb\u{fffd}c تقرير");
    }
}
