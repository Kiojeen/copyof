//! Which files hold the same bytes. Both the folder and the file search use this.
use crate::disk::{self, Id, Stat};
use rayon::prelude::*;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};

/// Seen from another thread while the work goes on, and used to stop it.
#[derive(Default)]
pub struct Watch {
    cancel: AtomicBool,
    stage: AtomicU8,
    /// Files listed so far.
    pub listed: AtomicU64,
    pub done: AtomicU64,
    /// Files while comparing starts, bytes while reading.
    pub total: AtomicU64,
    /// Bytes read in all stages.
    pub read: AtomicU64,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Stage {
    Listing,
    Starts,
    Contents,
    Checking,
}
impl Watch {
    pub fn cancel(&self) {
        self.cancel.store(true, Relaxed);
    }
    pub fn cancelled(&self) -> bool {
        self.cancel.load(Relaxed)
    }
    pub fn stage(&self) -> Stage {
        [Stage::Listing, Stage::Starts, Stage::Contents, Stage::Checking][self.stage.load(Relaxed) as usize]
    }
    pub fn enter(&self, stage: Stage, total: u64) {
        self.done.store(0, Relaxed);
        self.total.store(total, Relaxed);
        self.stage.store(stage as u8, Relaxed);
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Lost {
    Unreadable(String),
    /// Written to while the search ran, so nothing is certain about it.
    Changed,
    /// Reading it would download it.
    Cloud,
}
pub struct Same {
    /// Sorted. Paths that lead to one file, as hard links do, are in here too.
    pub groups: Vec<Vec<usize>>,
    pub lost: Vec<(usize, Lost)>,
}

const PIECE: u64 = 16 * 1024;
/// Many small reads at once are quick on every disk. More than a few long ones make a hard disk jump back and forth.
const SHORT_READS: usize = 8;
const LONG_READS: usize = 4;

pub fn threads(most: usize) -> rayon::ThreadPool {
    let n = std::thread::available_parallelism().map_or(4, |n| n.get()).min(most);
    rayon::ThreadPoolBuilder::new().num_threads(n).build().expect("the system has no room for more threads")
}

/// Size first, then the first piece, then every byte. None: cancelled.
/// What `files` says about size, time and id is corrected on the way.
pub fn find(files: &mut [Stat], path: impl Fn(usize) -> PathBuf + Sync, watch: &Watch) -> Option<Same> {
    let mut lost: HashMap<usize, Lost> = HashMap::new();
    let mut starts: HashMap<usize, blake3::Hash> = HashMap::new();
    let everything: Vec<usize> = (0..files.len()).collect();
    let groups = loop {
        let by_size = regroup(vec![everything.clone()], |i| (!lost.contains_key(&i)).then_some(files[i].size));
        let new: Vec<usize> = by_size.iter().flatten().copied().filter(|i| !starts.contains_key(i)).collect();
        if new.is_empty() {
            break regroup(by_size, |i| starts.get(&i).map(|h| *h.as_bytes()));
        }
        watch.enter(Stage::Starts, new.len() as u64);
        let found = each(SHORT_READS, &new, |&i, buffer| {
            let r = start(&path(i), &files[i], buffer, watch);
            watch.done.fetch_add(1, Relaxed);
            (i, r)
        });
        for (i, r) in found {
            match r {
                // Windows can list an old size for a file with hard links. Then it is compared once more, by the true one.
                Ok((now, hash)) => {
                    files[i] = now;
                    starts.insert(i, hash);
                }
                Err(e) => {
                    lost.insert(i, e);
                }
            }
        }
        if watch.cancelled() {
            return None;
        }
    };
    drop(starts);

    let (mut done, long): (Vec<_>, Vec<_>) = groups.into_iter().partition(|g| files[g[0]].size <= PIECE || files_in(g, files) < 2);
    // Hard links are read once.
    let mut one_of: HashMap<usize, usize> = HashMap::new();
    for g in &long {
        let mut first: HashMap<Id, usize> = HashMap::new();
        one_of.extend(g.iter().map(|&i| (i, files[i].id.map_or(i, |id| *first.entry(id).or_insert(i)))));
    }
    let mut read: Vec<usize> = one_of.iter().filter(|(i, one)| i == one).map(|(i, _)| *i).collect();
    // In the order they were listed, which is often close to the order on the disk.
    read.sort_unstable();
    watch.enter(Stage::Contents, read.iter().map(|&i| files[i].size).sum());
    let hashes: HashMap<usize, Result<blake3::Hash, Lost>> = each(LONG_READS, &read, |&i, buffer| (i, whole(&path(i), &files[i], buffer, watch))).into_iter().collect();
    if watch.cancelled() {
        return None;
    }
    for (i, one) in &one_of {
        if let Err(e) = &hashes[one] {
            lost.insert(*i, e.clone());
        }
    }
    done.extend(regroup(long, |i| hashes[&one_of[&i]].as_ref().ok().map(|h| *h.as_bytes())));

    // The search may have taken an hour. Only files that are still the same as when they were read count.
    let list: Vec<usize> = done.iter().flatten().copied().collect();
    watch.enter(Stage::Checking, list.len() as u64);
    let changed = each(SHORT_READS, &list, |&i, _| {
        let now = if watch.cancelled() { None } else { fs::symlink_metadata(path(i)).ok().map(|m| Stat::of(&m)) };
        watch.done.fetch_add(1, Relaxed);
        (!now.is_some_and(|n| n.size == files[i].size && n.time == files[i].time)).then_some(i)
    });
    if watch.cancelled() {
        return None;
    }
    lost.extend(changed.into_iter().flatten().map(|i| (i, Lost::Changed)));
    let groups = regroup(done, |i| (!lost.contains_key(&i)).then_some(()));
    let mut lost: Vec<_> = lost.into_iter().collect();
    lost.sort_by_key(|(i, _)| *i);
    Some(Same { groups, lost })
}

/// How many files a group really holds: hard links count once.
fn files_in(group: &[usize], files: &[Stat]) -> usize {
    let mut ids: Vec<Id> = group.iter().filter_map(|&i| files[i].id).collect();
    let nameless = group.len() - ids.len();
    ids.sort_unstable();
    ids.dedup();
    ids.len() + nameless
}

fn each<T: Send>(at_once: usize, list: &[usize], work: impl Fn(&usize, &mut [u8]) -> T + Sync) -> Vec<T> {
    thread_local!(static BUFFER: RefCell<Vec<u8>> = RefCell::new(vec![0; 1 << 20]));
    threads(at_once).install(|| list.par_iter().with_max_len(1).map(|i| BUFFER.with_borrow_mut(|b| work(i, b))).collect())
}

/// Splits groups by a key and keeps the parts with more than one file.
fn regroup<K: Ord + Send>(groups: Vec<Vec<usize>>, key: impl Fn(usize) -> Option<K>) -> Vec<Vec<usize>> {
    let mut out = Vec::new();
    for group in groups {
        let mut list: Vec<(K, usize)> = group.into_iter().filter_map(|i| key(i).map(|k| (k, i))).collect();
        list.sort_unstable();
        out.extend(list.chunk_by(|a, b| a.0 == b.0).filter(|c| c.len() > 1).map(|c| c.iter().map(|(_, i)| *i).collect::<Vec<_>>()));
    }
    out.sort_unstable();
    out
}

fn cannot(e: io::Error) -> Lost {
    // "Access is denied. (os error 5)": the number helps nobody.
    let text = e.to_string();
    Lost::Unreadable(text.split(" (os error").next().unwrap_or(&text).trim_end_matches('.').to_string())
}

fn start(path: &Path, listed: &Stat, buffer: &mut [u8], watch: &Watch) -> Result<(Stat, blake3::Hash), Lost> {
    if watch.cancelled() {
        return Err(Lost::Changed);
    }
    let mut file = disk::open(path).map_err(cannot)?;
    let (now, cloud) = disk::look(&file).map_err(cannot)?;
    if cloud {
        return Err(Lost::Cloud);
    }
    // Where the id is known beforehand, so are the true size and time.
    if listed.id.is_some() && *listed != now {
        return Err(Lost::Changed);
    }
    let hash = hash(&mut file, now.size.min(PIECE), buffer, watch, false)?;
    Ok((now, hash))
}

fn whole(path: &Path, before: &Stat, buffer: &mut [u8], watch: &Watch) -> Result<blake3::Hash, Lost> {
    let mut file = disk::open(path).map_err(cannot)?;
    if disk::look(&file).map_err(cannot)?.0 != *before {
        return Err(Lost::Changed);
    }
    let hash = hash(&mut file, before.size, buffer, watch, true)?;
    // A file that changes while it is read proves nothing.
    if disk::look(&file).map_err(cannot)?.0 != *before {
        return Err(Lost::Changed);
    }
    Ok(hash)
}

fn hash(file: &mut fs::File, size: u64, buffer: &mut [u8], watch: &Watch, count: bool) -> Result<blake3::Hash, Lost> {
    let mut hasher = blake3::Hasher::new();
    let mut left = size;
    while left > 0 {
        // Checked for every piece, so that a huge file does not delay the stop.
        if watch.cancelled() {
            return Err(Lost::Changed);
        }
        let most = left.min(buffer.len() as u64) as usize;
        match file.read(&mut buffer[..most]) {
            Ok(0) => return Err(Lost::Changed),
            Ok(n) => {
                hasher.update(&buffer[..n]);
                left -= n as u64;
                watch.read.fetch_add(n as u64, Relaxed);
                if count {
                    watch.done.fetch_add(n as u64, Relaxed);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(cannot(e)),
        }
    }
    Ok(hasher.finalize())
}
