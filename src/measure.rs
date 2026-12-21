//! Size, age and change fingerprint of a directory tree.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::Path;
use std::time::UNIX_EPOCH;

use walkdir::WalkDir;

use crate::model::TreeFingerprint;

pub(crate) struct TreeMeasurement {
    pub bytes: u64,
    pub allocated_bytes: u64,
    /// Blocks that nothing outside the tree shares, or `None` when the
    /// filesystem does not tell.
    pub exclusive_bytes: Option<u64>,
    pub modified_unix: Option<u64>,
    pub fingerprint: TreeFingerprint,
}

/// Measure a tree without following symbolic links. What cannot be read is left
/// out of the sizes and makes the exclusive size unknown.
pub(crate) fn measure_tree(root: &Path) -> TreeMeasurement {
    #[cfg(target_os = "macos")]
    if let Some(tally) = apfs::tally(root) {
        return tally.finish();
    }
    walk(root).finish()
}

/// One regular file as the filesystem describes it.
struct File {
    /// Device and inode, which all hard links to the file have in common.
    id: (u64, u64),
    links: u64,
    bytes: u64,
    allocated_bytes: u64,
    exclusive_bytes: Option<u64>,
}

/// A file with several hard links, of which some may be outside the tree.
struct LinkedFile {
    links: u64,
    seen: u64,
    exclusive_bytes: Option<u64>,
}

struct Tally {
    bytes: u64,
    allocated_bytes: u64,
    exclusive_bytes: Option<u64>,
    entries: u64,
    latest_modified_nanos: Option<u128>,
    linked: HashMap<(u64, u64), LinkedFile>,
}

impl Tally {
    fn new() -> Self {
        Self {
            bytes: 0,
            allocated_bytes: 0,
            exclusive_bytes: Some(0),
            entries: 0,
            latest_modified_nanos: None,
            linked: HashMap::new(),
        }
    }

    /// Count any entry other than a symbolic link.
    fn entry(&mut self, modified_nanos: Option<u128>) {
        self.entries = self.entries.saturating_add(1);
        self.latest_modified_nanos = self.latest_modified_nanos.max(modified_nanos);
    }

    fn file(&mut self, file: &File) {
        if file.links > 1 {
            if let Some(known) = self.linked.get_mut(&file.id) {
                known.seen += 1;
                return;
            }
            self.linked.insert(
                file.id,
                LinkedFile {
                    links: file.links,
                    seen: 1,
                    exclusive_bytes: file.exclusive_bytes,
                },
            );
        } else {
            self.exclusive(file.exclusive_bytes);
        }
        self.bytes = self.bytes.saturating_add(file.bytes);
        self.allocated_bytes = self.allocated_bytes.saturating_add(file.allocated_bytes);
    }

    fn directory(&mut self, allocated_bytes: u64, exclusive_bytes: Option<u64>) {
        self.allocated_bytes = self.allocated_bytes.saturating_add(allocated_bytes);
        self.exclusive(exclusive_bytes);
    }

    fn exclusive(&mut self, bytes: Option<u64>) {
        self.exclusive_bytes = self
            .exclusive_bytes
            .zip(bytes)
            .map(|(total, bytes)| total.saturating_add(bytes));
    }

    /// Leave out what could not be read. An entry that is gone by now takes up
    /// nothing, of any other the size is unknown.
    fn unreadable(&mut self, error: &io::Error) {
        if error.kind() != io::ErrorKind::NotFound {
            self.exclusive(None);
        }
    }

    fn finish(mut self) -> TreeMeasurement {
        for file in std::mem::take(&mut self.linked).into_values() {
            // A link outside the tree keeps the file's blocks in use.
            if file.seen >= file.links {
                self.exclusive(file.exclusive_bytes);
            }
        }
        TreeMeasurement {
            bytes: self.bytes,
            allocated_bytes: self.allocated_bytes,
            exclusive_bytes: self.exclusive_bytes,
            modified_unix: self
                .latest_modified_nanos
                .map(|nanos| (nanos / 1_000_000_000) as u64),
            fingerprint: TreeFingerprint {
                bytes: self.bytes,
                allocated_bytes: self.allocated_bytes,
                entries: self.entries,
                latest_modified_nanos: self.latest_modified_nanos,
            },
        }
    }
}

/// Look again at what can change between two scans.
pub(crate) fn start_scan() {
    #[cfg(target_os = "macos")]
    apfs::SNAPSHOTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
}

/// Measure with one `lstat` per entry, which works on every filesystem.
fn walk(root: &Path) -> Tally {
    #[cfg(unix)]
    let unshared_device = unshared_device(root);
    let mut tally = Tally::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let metadata = entry
            .map_err(io::Error::from)
            .and_then(|entry| fs::symlink_metadata(entry.path()));
        let metadata = match metadata {
            Ok(metadata) => metadata,
            Err(error) => {
                tally.unreadable(&error);
                continue;
            }
        };
        if metadata.file_type().is_symlink() {
            continue;
        }
        tally.entry(
            metadata
                .modified()
                .ok()
                .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
                .map(|since_epoch| since_epoch.as_nanos()),
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let allocated_bytes = metadata.blocks().saturating_mul(512);
            let exclusive_bytes =
                (unshared_device == Some(metadata.dev())).then_some(allocated_bytes);
            if metadata.is_file() {
                tally.file(&File {
                    id: (metadata.dev(), metadata.ino()),
                    links: metadata.nlink(),
                    bytes: metadata.len(),
                    allocated_bytes,
                    exclusive_bytes,
                });
            } else if metadata.is_dir() {
                tally.directory(allocated_bytes, exclusive_bytes);
            }
        }
        #[cfg(not(unix))]
        if metadata.is_file() {
            tally.file(&File {
                id: (0, 0),
                links: 1,
                bytes: metadata.len(),
                allocated_bytes: metadata.len(),
                exclusive_bytes: None,
            });
        }
    }
    tally
}

/// The device of `root` when its filesystem cannot share blocks between files,
/// so that a file's blocks are its own. Btrfs, XFS and others can share them
/// and do not say so in a file's metadata.
#[cfg(target_os = "linux")]
fn unshared_device(root: &Path) -> Option<u64> {
    use std::os::fd::AsRawFd;
    use std::os::unix::fs::MetadataExt;

    let directory = fs::File::open(root).ok()?;
    let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the descriptor is open and `stats` has room for the result, which
    // is read only after the call reports success.
    let stats = unsafe {
        if libc::fstatfs(directory.as_raw_fd(), stats.as_mut_ptr()) != 0 {
            return None;
        }
        stats.assume_init()
    };
    // The magic numbers of ext2, ext3 and ext4, and of tmpfs. The type of the
    // field differs between C libraries.
    if !matches!(stats.f_type, 0xEF53 | 0x0102_1994) {
        return None;
    }
    Some(directory.metadata().ok()?.dev())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn unshared_device(_root: &Path) -> Option<u64> {
    None
}

/// APFS returns the attributes of a whole directory at once, which is faster
/// than one `lstat` per file, and tells how much of a file is not shared with
/// clones or snapshots.
///
/// That private size is expensive, more so when several threads ask for it. So
/// it is only requested for files flagged as possible clones, unless the volume
/// has snapshots, which the flag does not cover.
#[cfg(target_os = "macos")]
mod apfs {
    use std::collections::HashMap;
    use std::ffi::{CStr, CString, OsStr};
    use std::fs::{self, OpenOptions};
    use std::io;
    use std::mem::MaybeUninit;
    use std::os::fd::AsRawFd;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::path::Path;
    use std::sync::{Mutex, PoisonError};
    use std::time::{Duration, Instant};

    use super::{File, Tally};
    use crate::process;

    /// What every entry has to come with.
    const DESCRIBED: u32 = libc::ATTR_CMN_NAME
        | libc::ATTR_CMN_OBJTYPE
        | libc::ATTR_CMN_MODTIME
        | libc::ATTR_CMN_FILEID;
    /// From `<sys/attr.h>`.
    const ATTR_CMN_ERROR: u32 = 0x2000_0000;
    const COMMON: u32 = libc::ATTR_CMN_RETURNED_ATTRS | ATTR_CMN_ERROR | DESCRIBED;
    const DIRECTORY: u32 = libc::ATTR_DIR_ALLOCSIZE;
    const FILE: u32 =
        libc::ATTR_FILE_LINKCOUNT | libc::ATTR_FILE_ALLOCSIZE | libc::ATTR_FILE_DATALENGTH;
    /// From `<sys/stat.h>`: the file may share blocks with another file.
    const EF_MAY_SHARE_BLOCKS: u64 = 1;

    /// What to request through the fork attributes to learn how much of a file
    /// is its own. Either way the answer takes 8 bytes.
    #[derive(Clone, Copy, PartialEq, Eq)]
    #[repr(u32)]
    pub(super) enum Sharing {
        /// Only clones share blocks, so the flags tell which files to ask about.
        Clones = libc::ATTR_CMNEXT_EXT_FLAGS,
        /// Any file may share its blocks with a snapshot.
        Snapshots = libc::ATTR_CMNEXT_PRIVATESIZE,
    }

    /// Object types of `<sys/vnode.h>`.
    const VREG: u32 = 1;
    const VDIR: u32 = 2;
    const VLNK: u32 = 5;

    /// Measure `root`, or return `None` when the tree is not entirely on one
    /// APFS volume or a directory cannot be read this way.
    pub(super) fn tally(root: &Path) -> Option<Tally> {
        let metadata = fs::symlink_metadata(root).ok()?;
        if !metadata.is_dir() {
            return None;
        }
        let mount_point = apfs_mount_point(root)?;
        let sharing = if has_snapshots(metadata.dev(), &mount_point) {
            Sharing::Snapshots
        } else {
            Sharing::Clones
        };
        tally_as(root, &metadata, sharing)
    }

    pub(super) fn tally_as(
        root: &Path,
        metadata: &fs::Metadata,
        sharing: Sharing,
    ) -> Option<Tally> {
        let device = metadata.dev();
        let mut tally = Tally::new();
        tally.entry(nanos(metadata.mtime(), metadata.mtime_nsec()));
        let allocated_bytes = metadata.blocks().saturating_mul(512);
        tally.directory(allocated_bytes, Some(allocated_bytes));

        // Words rather than bytes, because the kernel writes aligned records.
        let mut buffer = vec![0_u32; 16 * 1024];
        let mut pending = vec![root.to_path_buf()];
        while let Some(path) = pending.pop() {
            let opened = OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(&path);
            let directory = match opened {
                Ok(directory) => directory,
                Err(error) => {
                    tally.unreadable(&error);
                    continue;
                }
            };
            if directory.metadata().ok()?.dev() != device {
                return None;
            }
            loop {
                let count = match read_entries(&directory, sharing, &mut buffer) {
                    Ok(0) => break,
                    Ok(count) => count,
                    // The directory was removed after it was opened.
                    Err(error) if error.kind() == io::ErrorKind::NotFound => break,
                    Err(_) => return None,
                };
                let mut records = as_bytes(&buffer);
                for _ in 0..count {
                    let length = Fields(records).u32()? as usize;
                    let (record, rest) = records.split_at_checked(length)?;
                    records = rest;
                    let entry = match parse(record)? {
                        Ok(entry) => entry,
                        // The entry was removed while the directory was read.
                        Err(libc::ENOENT) => continue,
                        Err(_) => return None,
                    };
                    if entry.object_type == VLNK {
                        continue;
                    }
                    tally.entry(entry.modified_nanos);
                    match entry.object_type {
                        VREG => tally.file(&File {
                            id: (device, entry.file_id),
                            links: entry.links,
                            bytes: entry.bytes,
                            allocated_bytes: entry.allocated_bytes,
                            exclusive_bytes: match sharing {
                                Sharing::Snapshots => entry.extended,
                                Sharing::Clones if entry.extended? & EF_MAY_SHARE_BLOCKS == 0 => {
                                    Some(entry.allocated_bytes)
                                }
                                Sharing::Clones => private_size(&directory, entry.name),
                            },
                        }),
                        VDIR => {
                            tally.directory(entry.allocated_bytes, Some(entry.allocated_bytes));
                            pending.push(path.join(entry.name));
                        }
                        _ => {}
                    }
                }
            }
        }
        Some(tally)
    }

    /// Where the volume of `root` is mounted, or `None` when it is not APFS.
    fn apfs_mount_point(root: &Path) -> Option<String> {
        let path = CString::new(root.as_os_str().as_bytes()).ok()?;
        let mut stats = MaybeUninit::<libc::statfs>::uninit();
        // SAFETY: `path` is NUL-terminated and `stats` has room for the result,
        // which is read only after the call reports success.
        let stats = unsafe {
            if libc::statfs(path.as_ptr(), stats.as_mut_ptr()) != 0 {
                return None;
            }
            stats.assume_init()
        };
        // SAFETY: the kernel terminates both names within their arrays.
        let [kind, mount_point] = unsafe {
            [
                CStr::from_ptr(stats.f_fstypename.as_ptr()),
                CStr::from_ptr(stats.f_mntonname.as_ptr()),
            ]
        };
        (kind == c"apfs").then(|| mount_point.to_str().map(str::to_owned).ok())?
    }

    /// When each device was asked for its snapshots, and whether it had any.
    pub(super) static SNAPSHOTS: Mutex<Option<HashMap<u64, (Instant, bool)>>> = Mutex::new(None);

    /// Whether a volume has snapshots, assumed when that cannot be told. The
    /// answer is kept for a minute, as Time Machine adds snapshots by itself.
    fn has_snapshots(device: u64, mount_point: &str) -> bool {
        const KEEP: Duration = Duration::from_secs(60);
        const TIMEOUT: Duration = Duration::from_secs(5);

        // Held during the command, so that it runs once and not on every thread.
        let mut known = SNAPSHOTS.lock().unwrap_or_else(PoisonError::into_inner);
        let known = known.get_or_insert_default();
        if let Some((asked, answer)) = known.get(&device)
            && asked.elapsed() < KEEP
        {
            return *answer;
        }
        let answer = !process::run(
            "/usr/sbin/diskutil",
            &["apfs", "listSnapshots", "-plist", mount_point],
            TIMEOUT,
        )
        .is_ok_and(|output| output.success && lists_no_snapshots(&output.stdout_text()));
        known.insert(device, (Instant::now(), answer));
        answer
    }

    /// Whether the property list from `diskutil` has an empty list of snapshots.
    pub(super) fn lists_no_snapshots(plist: &str) -> bool {
        plist
            .split_once("<key>Snapshots</key>")
            .is_some_and(|(_, value)| value.trim_start().starts_with("<array/>"))
    }

    /// How much of one file is not shared, `None` when that cannot be told.
    /// Leaves out its resource fork.
    fn private_size(directory: &fs::File, name: &OsStr) -> Option<u64> {
        let name = CString::new(name.as_bytes()).ok()?;
        let mut request = attributes(0, 0, 0, Sharing::Snapshots);
        // The length of the answer, then the size.
        let mut answer = [0_u32; 3];
        // SAFETY: the descriptor is open, `name` is NUL-terminated, `request` is
        // a valid attribute list and the kernel writes at most the given number
        // of bytes.
        let result = unsafe {
            libc::getattrlistat(
                directory.as_raw_fd(),
                name.as_ptr(),
                (&raw mut request).cast(),
                answer.as_mut_ptr().cast(),
                size_of_val(&answer),
                (libc::FSOPT_ATTR_CMN_EXTENDED | libc::FSOPT_NOFOLLOW).into(),
            )
        };
        if result != 0 {
            // A file that is gone by now takes up nothing.
            let gone = io::Error::last_os_error().kind() == io::ErrorKind::NotFound;
            return gone.then_some(0);
        }
        let mut fields = Fields(as_bytes(&answer));
        (fields.u32()? as usize == size_of_val(&answer)).then(|| fields.u64())?
    }

    fn attributes(common: u32, directory: u32, file: u32, sharing: Sharing) -> libc::attrlist {
        libc::attrlist {
            bitmapcount: libc::ATTR_BIT_MAP_COUNT,
            reserved: 0,
            commonattr: common,
            volattr: 0,
            dirattr: directory,
            fileattr: file,
            forkattr: sharing as u32,
        }
    }

    /// Fill `buffer` with the records of the next entries and return how many
    /// there are, 0 at the end of the directory.
    fn read_entries(
        directory: &fs::File,
        sharing: Sharing,
        buffer: &mut [u32],
    ) -> io::Result<usize> {
        let mut request = attributes(COMMON, DIRECTORY, FILE, sharing);
        // SAFETY: the descriptor is open, `request` is a valid attribute list
        // and the kernel writes at most the given number of bytes.
        let count = unsafe {
            libc::getattrlistbulk(
                directory.as_raw_fd(),
                (&raw mut request).cast(),
                buffer.as_mut_ptr().cast(),
                size_of_val(buffer),
                libc::FSOPT_ATTR_CMN_EXTENDED.into(),
            )
        };
        usize::try_from(count).map_err(|_| io::Error::last_os_error())
    }

    fn as_bytes(buffer: &[u32]) -> &[u8] {
        // SAFETY: the result covers the same initialized memory, and every
        // byte pattern is a valid `u8`.
        unsafe { std::slice::from_raw_parts(buffer.as_ptr().cast(), size_of_val(buffer)) }
    }

    fn nanos(seconds: i64, nanoseconds: i64) -> Option<u128> {
        Some(u128::try_from(seconds).ok()? * 1_000_000_000 + u128::try_from(nanoseconds).ok()?)
    }

    #[derive(Default)]
    struct Entry<'a> {
        name: &'a OsStr,
        object_type: u32,
        modified_nanos: Option<u128>,
        file_id: u64,
        links: u64,
        bytes: u64,
        allocated_bytes: u64,
        /// The answer to the requested `Sharing`.
        extended: Option<u64>,
    }

    /// Read one record: its length, which attributes follow, and those in the
    /// order of their bits. Returns the error code of an entry the kernel could
    /// not describe, and `None` for a record that lacks an expected attribute.
    fn parse(record: &[u8]) -> Option<Result<Entry<'_>, i32>> {
        let mut fields = Fields(record);
        fields.u32()?;
        let [common, _volume, directory, file, extended] = [
            fields.u32()?,
            fields.u32()?,
            fields.u32()?,
            fields.u32()?,
            fields.u32()?,
        ];
        if common & ATTR_CMN_ERROR != 0 {
            let error = fields.u32()?;
            if error != 0 {
                return Some(Err(error.cast_signed()));
            }
        }
        if common & DESCRIBED != DESCRIBED {
            return None;
        }

        let name_field = fields.0;
        let offset = usize::try_from(fields.u32()?.cast_signed()).ok()?;
        let length = fields.u32()? as usize;
        // The length includes the terminating NUL.
        let name = name_field.get(offset..offset.checked_add(length)?.checked_sub(1)?)?;
        let mut entry = Entry {
            name: OsStr::from_bytes(name),
            object_type: fields.u32()?,
            modified_nanos: nanos(fields.i64()?, fields.i64()?),
            file_id: fields.u64()?,
            ..Entry::default()
        };
        if entry.object_type == VDIR && directory & DIRECTORY != 0 {
            entry.allocated_bytes = fields.u64()?;
        }
        if entry.object_type == VREG {
            if file & FILE != FILE {
                return None;
            }
            entry.links = fields.u32()?.into();
            entry.allocated_bytes = fields.u64()?;
            entry.bytes = fields.u64()?;
            if extended != 0 {
                entry.extended = Some(fields.u64()?);
            }
        }
        Some(Ok(entry))
    }

    /// Reads packed values from the front of a record.
    struct Fields<'a>(&'a [u8]);

    impl Fields<'_> {
        fn take<const N: usize>(&mut self) -> Option<[u8; N]> {
            let (value, rest) = self.0.split_first_chunk()?;
            self.0 = rest;
            Some(*value)
        }

        fn u32(&mut self) -> Option<u32> {
            self.take().map(u32::from_ne_bytes)
        }

        fn u64(&mut self) -> Option<u64> {
            self.take().map(u64::from_ne_bytes)
        }

        fn i64(&mut self) -> Option<i64> {
            self.take().map(i64::from_ne_bytes)
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::*;

    const MIB: u64 = 1024 * 1024;

    /// Bytes no filesystem can compress or store inline.
    fn write_noise(path: &Path, length: u64) {
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let noise: Vec<u8> = (0..length / 8)
            .flat_map(|_| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                state.to_ne_bytes()
            })
            .collect();
        fs::write(path, noise).unwrap();
        // Blocks are assigned when the data reaches the disk.
        fs::File::open(path).unwrap().sync_all().unwrap();
    }

    /// Union mounts keep a removed directory that came from a lower layer.
    #[test]
    #[cfg(not(target_os = "linux"))]
    fn a_directory_is_only_exclusive_where_that_is_known() {
        let temp = tempdir().unwrap();

        assert_eq!(walk(temp.path()).finish().exclusive_bytes, None);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn a_new_scan_asks_for_snapshots_again() {
        const DEVICE: u64 = u64::MAX;
        let known = || apfs::SNAPSHOTS.lock().unwrap();
        known()
            .get_or_insert_default()
            .insert(DEVICE, (std::time::Instant::now(), false));
        let temp = tempdir().unwrap();

        crate::discover(&crate::DiscoveryOptions {
            roots: vec![temp.path().to_path_buf()],
            scope: crate::ScopeFilter::Project,
            kinds: Vec::new(),
            protect_days: 7,
        })
        .unwrap();

        assert!(
            !known()
                .as_ref()
                .is_some_and(|known| known.contains_key(&DEVICE))
        );
    }

    #[test]
    fn a_hard_link_outside_the_tree_keeps_its_blocks() {
        let temp = tempdir().unwrap();
        let tree = temp.path().join("tree");
        fs::create_dir(&tree).unwrap();
        write_noise(&tree.join("own"), MIB);
        write_noise(&tree.join("inside"), MIB);
        fs::hard_link(tree.join("inside"), tree.join("inside-again")).unwrap();
        write_noise(&temp.path().join("store"), 4 * MIB);
        fs::hard_link(temp.path().join("store"), tree.join("from-store")).unwrap();

        let measured = measure_tree(&tree);

        assert_eq!(measured.bytes, 6 * MIB);
        assert!(measured.allocated_bytes >= 6 * MIB);
        // A filesystem that may share blocks reports nothing instead.
        match measured.exclusive_bytes {
            Some(exclusive) => assert!((2 * MIB..3 * MIB).contains(&exclusive), "{exclusive}"),
            None => assert_ne!(std::env::consts::OS, "macos", "APFS always tells"),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn cloned_files_are_not_exclusive() {
        let temp = tempdir().unwrap();
        let tree = temp.path().join("tree");
        fs::create_dir(&tree).unwrap();
        let original = temp.path().join("original");
        write_noise(&original, 4 * MIB);
        // `fs::copy` clones on APFS.
        fs::copy(&original, tree.join("clone")).unwrap();
        write_noise(&tree.join("own"), MIB);

        let shared = measure_tree(&tree);
        assert!(shared.allocated_bytes >= 5 * MIB);
        assert_eq!(shared.exclusive_bytes, Some(MIB));

        fs::remove_file(&original).unwrap();
        assert_eq!(measure_tree(&tree).exclusive_bytes, Some(5 * MIB));
    }

    #[test]
    fn what_cannot_be_read_makes_the_exclusive_size_unknown() {
        use std::os::unix::fs::PermissionsExt;

        let temp = tempdir().unwrap();
        let tree = temp.path().join("tree");
        let closed = tree.join("closed");
        fs::create_dir_all(&closed).unwrap();
        write_noise(&closed.join("file"), MIB);
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o000)).unwrap();
        // The superuser reads it anyway.
        let readable = fs::read_dir(&closed).is_ok();

        let measured = [measure_tree(&tree), walk(&tree).finish()];
        fs::set_permissions(&closed, fs::Permissions::from_mode(0o700)).unwrap();
        for measured in measured {
            assert!(readable || measured.exclusive_bytes.is_none());
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_volume_has_no_snapshots_only_when_the_list_says_so() {
        let list = |value: &str| format!("<dict>\n\t<key>Snapshots</key>\n\t{value}\n</dict>");

        assert!(apfs::lists_no_snapshots(&list("<array/>")));
        assert!(!apfs::lists_no_snapshots(&list(
            "<array>\n\t\t<dict/>\n\t</array>"
        )));
        assert!(!apfs::lists_no_snapshots("<dict/>"));
        assert!(!apfs::lists_no_snapshots(""));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn listing_whole_directories_measures_the_same_as_walking() {
        use std::os::unix::fs::{MetadataExt, symlink};

        let temp = tempdir().unwrap();
        let tree = temp.path().join("tree");
        fs::create_dir_all(tree.join("a/b/c")).unwrap();
        fs::create_dir(tree.join("empty")).unwrap();
        // More entries than one call returns.
        for index in 0..1500 {
            fs::write(tree.join(format!("a/b/file-{index:0>60}")), [1; 7]).unwrap();
        }
        fs::write(tree.join("a/naïve \u{1F9E1}"), "text").unwrap();
        fs::write(tree.join("nothing"), "").unwrap();
        fs::hard_link(
            tree.join("a/b/file-".to_owned() + &"0".repeat(60)),
            tree.join("link"),
        )
        .unwrap();
        symlink("/etc", tree.join("to-directory")).unwrap();
        symlink("missing", tree.join("dangling")).unwrap();
        // The socket file stays after the listener is gone.
        drop(std::os::unix::net::UnixListener::bind(tree.join("socket")).unwrap());
        let plain = temp.path().join("plain");
        fs::write(&plain, "compressible ".repeat(100_000)).unwrap();
        let compressed = std::process::Command::new("/usr/bin/ditto")
            .args(["--noclone", "--hfsCompression"])
            .args([&plain, &tree.join("compressed")])
            .status()
            .unwrap();
        assert!(compressed.success());
        let blocks = |path: &Path| fs::metadata(path).unwrap().blocks();
        assert!(blocks(&tree.join("compressed")) < blocks(&plain));
        let sparse = fs::File::create(tree.join("sparse")).unwrap();
        sparse.set_len(64 * MIB).unwrap();
        let forked = tree.join("forked");
        fs::write(&forked, "data").unwrap();
        fs::write(forked.join("..namedfork/rsrc"), vec![7; 100_000]).unwrap();
        let old = fs::File::create(tree.join("before-1970")).unwrap();
        old.set_modified(UNIX_EPOCH - std::time::Duration::from_secs(1000))
            .unwrap();
        let newest = UNIX_EPOCH + std::time::Duration::new(4_000_000_000, 123_456_789);
        fs::File::open(tree.join("a/b/c"))
            .unwrap()
            .set_modified(newest)
            .unwrap();

        // One clone, so that both ways to learn what is shared have work to do.
        fs::copy(&plain, tree.join("clone")).unwrap();
        let metadata = fs::symlink_metadata(&tree).unwrap();
        let [listed, thorough] = [apfs::Sharing::Clones, apfs::Sharing::Snapshots].map(|sharing| {
            apfs::tally_as(&tree, &metadata, sharing)
                .expect("the test runs on APFS")
                .finish()
        });
        let walked = walk(&tree).finish();

        assert_eq!(listed.fingerprint, thorough.fingerprint);
        let exclusive = listed.exclusive_bytes.unwrap();
        // The private size leaves out resource forks, where compressed content
        // is stored as well.
        let forks = blocks(&tree.join("compressed")) + blocks(&forked) - blocks(&tree.join("link"));
        assert_eq!(exclusive - thorough.exclusive_bytes.unwrap(), forks * 512);
        assert!((1..listed.allocated_bytes).contains(&exclusive));

        assert_eq!(listed.fingerprint, walked.fingerprint);
        // 5 directories, 1500 small files and 9 others, but no symbolic links.
        assert_eq!(listed.fingerprint.entries, 1514);
        assert_eq!(listed.modified_unix, Some(4_000_000_000));
        assert_eq!(
            (listed.bytes, listed.allocated_bytes),
            (walked.bytes, walked.allocated_bytes)
        );
    }
}
