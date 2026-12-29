//! What differs between Windows, Linux and macOS: file identity, cloud files, and what makes up the whole system.
use std::collections::{HashMap, HashSet};
use std::ffi::OsStr;
use std::fs::{self, File, Metadata};
use std::io;
use std::path::{Path, PathBuf};

/// One file on a disk, whatever it is called: two paths with the same id are hard links, or two ways to reach one file.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct Id(u64, u64, u64);

/// If any of this changes, the file changed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stat {
    pub size: u64,
    /// Nanoseconds since 1970.
    pub time: i64,
    /// Windows only tells after opening the file, so it is not known for every file.
    pub id: Option<Id>,
}

impl Stat {
    pub fn of(m: &Metadata) -> Stat {
        Stat { size: m.len(), time: time(m), id: id_from(m) }
    }
}

/// Opens a file to read it once from start to end.
pub fn open(path: &Path) -> io::Result<File> {
    let mut o = File::options();
    o.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_NO_RECALL, FILE_FLAG_SEQUENTIAL_SCAN};
        o.custom_flags(FILE_FLAG_SEQUENTIAL_SCAN | FILE_FLAG_OPEN_NO_RECALL);
    }
    #[cfg(unix)]
    {
        // A file replaced by a link or a pipe after it was listed must not lead elsewhere or wait forever.
        use std::os::unix::fs::OpenOptionsExt;
        o.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    o.open(path)
}

/// What an open file is now, and whether reading it would download it.
pub fn look(file: &File) -> io::Result<(Stat, bool)> {
    let m = file.metadata()?;
    let mut stat = Stat::of(&m);
    #[cfg(windows)]
    {
        stat.id = windows::id(file);
    }
    #[cfg(not(windows))]
    let _ = &mut stat;
    Ok((stat, in_cloud(&m)))
}

/// A path as people write it. Inside the program Windows paths start with `\\?\`, which allows long and odd names.
pub fn plain(p: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        if let Some(Component::Prefix(prefix)) = p.components().next() {
            let mut start = match prefix.kind() {
                Prefix::VerbatimDisk(d) => std::ffi::OsString::from(format!("{}:", d as char)),
                Prefix::VerbatimUNC(server, share) => {
                    let mut s = std::ffi::OsString::from(r"\\");
                    s.push(server);
                    s.push(r"\");
                    s.push(share);
                    s
                }
                _ => return p.to_path_buf(),
            };
            let rest = p.components().skip(1).collect::<PathBuf>();
            start.push(rest);
            return start.into();
        }
    }
    p.to_path_buf()
}

/// The one true spelling of a place: links, `..`, short names and letter case are resolved.
pub fn real(p: &Path) -> io::Result<PathBuf> {
    match fs::canonicalize(p) {
        Ok(p) => Ok(p),
        // Some RAM disks and virtual drives open fine but cannot name themselves.
        #[cfg(windows)]
        Err(e) if fs::read_dir(p).is_err() => Err(e),
        #[cfg(windows)]
        Err(_) => std::path::absolute(p),
        #[cfg(not(windows))]
        Err(e) => Err(e),
    }
}

/// Where the person's own files are.
pub fn home() -> Option<PathBuf> {
    #[cfg(windows)]
    return std::env::var_os("USERPROFILE").map(|h| real(Path::new(&h)).unwrap_or(h.into()));
    #[cfg(not(windows))]
    std::env::var_os("HOME").map(PathBuf::from)
}

#[cfg(unix)]
fn id_from(m: &Metadata) -> Option<Id> {
    use std::os::unix::fs::MetadataExt;
    Some(Id(m.dev(), m.ino(), 0))
}
#[cfg(not(unix))]
fn id_from(_: &Metadata) -> Option<Id> {
    None
}

#[cfg(unix)]
fn time(m: &Metadata) -> i64 {
    use std::os::unix::fs::MetadataExt;
    m.mtime().saturating_mul(1_000_000_000).saturating_add(m.mtime_nsec())
}
#[cfg(windows)]
fn time(m: &Metadata) -> i64 {
    use std::os::windows::fs::MetadataExt;
    // Windows counts tenths of a microsecond since 1601.
    let ns = (i128::from(m.last_write_time()) - 116_444_736_000_000_000) * 100;
    ns.clamp(i128::from(i64::MIN), i128::from(i64::MAX)) as i64
}

/// The content is not on this disk: reading it would make OneDrive, iCloud or a similar service download it.
/// A cloud file that was already downloaded says no here, even though Windows may still mark it as special.
pub fn in_cloud(m: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        cloud_bits(m.file_attributes(), m.is_dir())
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const SF_DATALESS: u32 = 0x4000_0000;
        m.st_flags() & SF_DATALESS != 0
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    {
        let _ = m;
        false
    }
}
/// Listing a folder downloads no contents, so only a folder that does not exist here at all is left alone.
#[cfg(any(windows, test))]
fn cloud_bits(attributes: u32, folder: bool) -> bool {
    const OFFLINE: u32 = 0x1000;
    const RECALL_ON_OPEN: u32 = 0x4_0000;
    const RECALL_ON_DATA_ACCESS: u32 = 0x40_0000;
    attributes & if folder { RECALL_ON_OPEN } else { OFFLINE | RECALL_ON_OPEN | RECALL_ON_DATA_ACCESS } != 0
}

/// Windows can hide from a program that a file is only in the cloud. Ask to be told.
pub fn see_cloud_files() {
    #[cfg(windows)]
    unsafe {
        windows_sys::Wdk::Storage::FileSystem::RtlSetProcessPlaceholderCompatibilityMode(2 /* PHCM_EXPOSE_PLACEHOLDERS */);
    }
}

/// The places that together hold every file, and the drives left out with the reason.
pub fn whole_system() -> (Vec<PathBuf>, Vec<(PathBuf, &'static str)>) {
    #[cfg(windows)]
    return windows::drives();
    #[cfg(not(windows))]
    (vec![PathBuf::from("/")], Vec::new())
}

/// Folders where another disk or a made-up file system begins, and which are not entered from above.
/// Local disks are not in the list.
pub fn borders() -> HashMap<PathBuf, &'static str> {
    #[allow(unused_mut)]
    let mut all: HashMap<PathBuf, &'static str> = HashMap::new();
    #[cfg(unix)]
    for p in ["/proc", "/sys", "/dev", "/run"] {
        all.insert(p.into(), NOT_FILES);
    }
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::unix::ffi::OsStringExt;
        for (point, kind) in mounts(&fs::read("/proc/self/mountinfo").unwrap_or_default()) {
            if let Some(why) = foreign(&kind) {
                all.insert(std::ffi::OsString::from_vec(point).into(), why);
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        // `/Users` and others are shown a second time in here.
        all.insert("/System/Volumes".into(), "the same files as elsewhere");
        all.extend(macos::borders());
    }
    all
}
#[cfg(any(unix, test))]
const NOT_FILES: &str = "made up by the system, not on a disk";

/// Mount points and their file systems, from the Linux list.
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn mounts(list: &[u8]) -> Vec<(Vec<u8>, String)> {
    let mut out = Vec::new();
    for line in list.split(|b| *b == b'\n') {
        let words: Vec<&[u8]> = line.split(|b| *b == b' ').collect();
        let (Some(point), Some(dash)) = (words.get(4), words.iter().position(|w| *w == b"-")) else { continue };
        let Some(kind) = words.get(dash + 1) else { continue };
        // Spaces and line breaks in a name are written as \040 and the like.
        let mut name = Vec::new();
        let mut rest = *point;
        while let Some((&b, after)) = rest.split_first() {
            let code = after.get(..3).and_then(|d| std::str::from_utf8(d).ok()).and_then(|d| u8::from_str_radix(d, 8).ok());
            match code.filter(|_| b == b'\\') {
                Some(c) => (name.push(c), rest = &after[3..]),
                None => (name.push(b), rest = after),
            };
        }
        out.push((name, String::from_utf8_lossy(kind).into_owned()));
    }
    out
}
/// Why a file system is not entered from above. None for a local disk.
#[cfg(any(target_os = "linux", target_os = "android", test))]
fn foreign(kind: &str) -> Option<&'static str> {
    match kind {
        "nfs" | "nfs4" | "cifs" | "smb3" | "smbfs" | "9p" | "v9fs" | "drvfs" | "afs" | "ceph" | "lustre" | "beegfs" | "gfs2" | "ocfs2" | "davfs" | "ncpfs" => Some("network or shared drive"),
        "fuseblk" => None,
        // sshfs, rclone, and views that show other folders again.
        k if k == "fuse" || k.starts_with("fuse.") => Some("network or virtual drive"),
        "proc" | "sysfs" | "devtmpfs" | "devpts" | "tmpfs" | "ramfs" | "cgroup" | "cgroup2" | "securityfs" | "debugfs" | "tracefs" | "configfs" | "fusectl" | "mqueue" | "hugetlbfs" | "pstore" | "bpf"
        | "autofs" | "binfmt_misc" | "efivarfs" | "rpc_pipefs" | "nsfs" | "selinuxfs" => Some(NOT_FILES),
        "squashfs" | "erofs" | "overlay" | "iso9660" | "udf" => Some("an image, a container or a disc"),
        _ => None,
    }
}

/// Places the system or an installer fills. Equal files are normal there, and removing one breaks things.
pub struct System {
    folders: HashSet<PathBuf>,
}
impl Default for System {
    fn default() -> Self {
        #[cfg(windows)]
        let folders = {
            let vars = ["SystemRoot", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432"];
            let mut all: Vec<PathBuf> = vars.iter().filter_map(std::env::var_os).map(PathBuf::from).collect();
            all.extend(std::env::var_os("ProgramData").map(|p| Path::new(&p).join("Package Cache")));
            all.iter().filter_map(|p| real(p).ok()).collect()
        };
        #[cfg(target_os = "macos")]
        let folders = ["/System", "/Library", "/Applications", "/usr", "/bin", "/sbin", "/opt", "/cores", "/private/etc", "/private/var"].iter().map(PathBuf::from).collect();
        #[cfg(not(any(windows, target_os = "macos")))]
        let folders = [
            "/bin", "/sbin", "/lib", "/lib32", "/lib64", "/libx32", "/usr", "/opt", "/etc", "/boot", "/snap", "/nix", "/gnu", "/ostree", "/sysroot", "/var/lib", "/var/cache", "/timeshift",
        ]
        .iter()
        .map(PathBuf::from)
        .collect();
        System { folders }
    }
}
impl System {
    pub fn has(&self, path: &Path) -> bool {
        self.folders.contains(path) || path.file_name().is_some_and(|n| own_by_name(n, path.parent().is_some_and(|p| p.parent().is_none())))
    }
}
/// Names the system uses for itself. On Windows most count only at the top of a drive.
fn own_by_name(name: &OsStr, at_top: bool) -> bool {
    let Some(name) = name.to_str() else { return false };
    if cfg!(windows) {
        const TOP: [&str; 14] = [
            "Windows.old", "System Volume Information", "Recovery", "$WinREAgent", "$Windows.~BT", "$Windows.~WS", "$SysReset", "Config.Msi", "MSOCache", "PerfLogs", "pagefile.sys", "hiberfil.sys",
            "swapfile.sys", "DumpStack.log.tmp",
        ];
        at_top && TOP.iter().any(|n| n.eq_ignore_ascii_case(name))
    } else {
        // Snapshots show every file again. The others are the search index and versions macOS keeps on each disk.
        [".snapshots", "lost+found", ".Spotlight-V100", ".DocumentRevisions-V100", ".fseventsd"].contains(&name)
    }
}
pub fn is_trash(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else { return false };
    if cfg!(windows) {
        return ["$Recycle.Bin", "RECYCLER"].iter().any(|n| n.eq_ignore_ascii_case(name));
    }
    name == ".Trash" || name == ".Trashes" || name.starts_with(".Trash-") || (name == "Trash" && path.parent().is_some_and(|p| p.ends_with(".local/share")))
}

#[cfg(windows)]
mod windows {
    use super::Id;
    use std::fs::File;
    use std::os::windows::io::AsRawHandle;
    use std::path::PathBuf;
    use windows_sys::Win32::Storage::FileSystem::*;

    pub fn id(file: &File) -> Option<Id> {
        let handle = file.as_raw_handle();
        // SAFETY: both calls fill a plain struct of the size they are given, for a handle that stays open.
        unsafe {
            let mut long: FILE_ID_INFO = std::mem::zeroed();
            if GetFileInformationByHandleEx(handle, FileIdInfo, (&raw mut long).cast(), size_of::<FILE_ID_INFO>() as u32) != 0 {
                let n = u128::from_le_bytes(long.FileId.Identifier);
                // Some network drives have no ids and say all zeros or all ones.
                return (n != 0 && n != u128::MAX).then_some(Id(long.VolumeSerialNumber, n as u64, (n >> 64) as u64));
            }
            let mut short: BY_HANDLE_FILE_INFORMATION = std::mem::zeroed();
            if GetFileInformationByHandle(handle, &mut short) == 0 {
                return None;
            }
            let n = u64::from(short.nFileIndexHigh) << 32 | u64::from(short.nFileIndexLow);
            (n != 0 && n != u64::MAX).then_some(Id(u64::from(short.dwVolumeSerialNumber), n, 0))
        }
    }

    pub fn drives() -> (Vec<PathBuf>, Vec<(PathBuf, &'static str)>) {
        let (mut use_, mut left_out) = (Vec::new(), Vec::new());
        // SAFETY: the texts end with a zero, and the buffer length is the real one.
        unsafe {
            let there = GetLogicalDrives();
            for n in (0..26u8).filter(|n| there >> n & 1 == 1) {
                let root = format!("{}:\\", (b'A' + n) as char);
                let wide: Vec<u16> = root.encode_utf16().chain([0]).collect();
                let mut name = [0u16; 64];
                match GetDriveTypeW(wide.as_ptr()) {
                    // Google Drive and similar pretend to be a local disk and would download everything. Windows
                    // knows no volume behind them. The same goes for `subst` letters, which only repeat a folder.
                    3 if GetVolumeNameForVolumeMountPointW(wide.as_ptr(), name.as_mut_ptr(), 64) == 0 => left_out.push((root.into(), "virtual or cloud drive")),
                    3 => use_.push(root.into()),
                    2 => left_out.push((root.into(), "removable drive")),
                    4 => left_out.push((root.into(), "network drive")),
                    5 => left_out.push((root.into(), "CD or DVD drive")),
                    6 => left_out.push((root.into(), "RAM disk")),
                    _ => {}
                }
            }
        }
        (use_, left_out)
    }
}

#[cfg(target_os = "macos")]
mod macos {
    use std::ffi::{CStr, OsStr};
    use std::os::unix::ffi::OsStrExt;
    use std::path::PathBuf;

    pub fn borders() -> Vec<(PathBuf, &'static str)> {
        // SAFETY: the first call asks for the count, the second fills at most that many entries.
        let list = unsafe {
            let count = libc::getfsstat(std::ptr::null_mut(), 0, libc::MNT_NOWAIT).max(0) as usize + 8;
            let mut list: Vec<libc::statfs> = Vec::with_capacity(count);
            let got = libc::getfsstat(list.as_mut_ptr(), (count * size_of::<libc::statfs>()) as i32, libc::MNT_NOWAIT);
            list.set_len(got.clamp(0, count as i32) as usize);
            list
        };
        let text = |t: &[libc::c_char]| unsafe { CStr::from_ptr(t.as_ptr()) }.to_bytes().to_vec();
        list.iter()
            .filter_map(|m| {
                let why = match text(&m.f_fstypename).as_slice() {
                    b"devfs" | b"autofs" => super::NOT_FILES,
                    _ if m.f_flags & libc::MNT_LOCAL as u32 == 0 => "network drive",
                    _ => return None,
                };
                Some((PathBuf::from(OsStr::from_bytes(&text(&m.f_mntonname))), why))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_cloud_file_is_left_alone_unless_it_is_already_here() {
        const REPARSE_POINT: u32 = 0x400;
        const PINNED: u32 = 0x8_0000;
        assert!(cloud_bits(REPARSE_POINT | 0x40_0000, false) && cloud_bits(0x1000, false) && cloud_bits(0x4_0000, true));
        assert!(!cloud_bits(REPARSE_POINT | PINNED | 0x20, false));
        assert!(!cloud_bits(REPARSE_POINT | 0x40_0000, true), "listing a folder downloads nothing");
    }
    #[test]
    fn linux_mounts_are_sorted_into_disks_and_others() {
        let list = b"36 35 98:0 / / rw,noatime master:1 - ext4 /dev/root rw\n40 36 0:5 / /proc rw - proc proc rw\n\
            41 36 0:50 / /home/me/my\\040nas rw shared:7 master:1 - cifs //nas/x rw\n42 36 8:1 / /mnt/win rw - fuseblk /dev/sda1 rw\n43 36 0:51 / /home/me/ssh rw - fuse.sshfs x rw\nbroken line\n";
        let found: Vec<(String, bool)> = mounts(list).into_iter().map(|(p, k)| (String::from_utf8(p).unwrap(), foreign(&k).is_some())).collect();
        let want = [("/", false), ("/proc", true), ("/home/me/my nas", true), ("/mnt/win", false), ("/home/me/ssh", true)];
        assert_eq!(found, want.map(|(p, f)| (p.to_string(), f)));
    }
    #[cfg(windows)]
    #[test]
    fn windows_paths_are_shown_without_the_technical_start() {
        for (inside, shown) in [(r"\\?\C:\a\b", r"C:\a\b"), (r"\\?\C:\", r"C:\"), (r"\\?\UNC\nas\x\a", r"\\nas\x\a"), (r"C:\a", r"C:\a"), (r"a\b", r"a\b")] {
            assert_eq!(plain(Path::new(inside)), Path::new(shown), "{inside}");
        }
    }
    #[cfg(windows)]
    #[test]
    fn windows_itself_and_the_recycle_bin_are_system_places() {
        let system = System::default();
        let root = real(&PathBuf::from(std::env::var_os("SystemRoot").unwrap())).unwrap();
        assert!(system.has(&root) && !system.has(&root.join("System32")));
        assert!(system.has(Path::new(r"\\?\D:\System Volume Information")) && !system.has(Path::new(r"\\?\D:\me\Recovery")));
        assert!(is_trash(Path::new(r"\\?\D:\$RECYCLE.BIN")));
    }
}
