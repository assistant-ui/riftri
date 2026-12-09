use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use sha2::{Digest, Sha256};

pub(crate) fn open_regular(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(io::Error::other("integrity input is not a regular file"));
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes()
            & windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT
            != 0
        {
            return Err(io::Error::other("integrity input is a reparse point"));
        }
    }
    Ok(file)
}

/// Stored completion-marker prefixes. A marker names its own scheme so reuse
/// verification recomputes exactly the digest that materialization recorded,
/// and anything else fails closed as corruption.
pub(crate) const MARKER_V1_PREFIX: &[u8] = b"riftri-base-sha256-v1\n";
pub(crate) const MARKER_V2_PREFIX: &[u8] = b"riftri-base-sha256-v2\n";

/// The v1 (content-only) marker: bytes, tree shape, symlink targets, and
/// `mode & 0o777`. It is blind to special permission bits, extended
/// attributes, and macOS ACLs. New completion markers use [`marker_v2`]; this
/// digest is retained verbatim because the persisted compaction and
/// forced-removal snapshot formats compose it.
pub(crate) fn marker(root: &Path) -> io::Result<Vec<u8>> {
    marker_v1(root, SpecialEntries::Refuse)
}

/// The v1 digest of a live worktree rather than a base. FIFOs, sockets, and
/// device nodes, which a base can never hold but a worktree may (a dev
/// server's socket), are hashed by kind and mode instead of refused, so
/// forced removal and compaction can tell whether one appeared or changed.
/// A tree without them digests exactly as [`marker`] does.
pub(crate) fn worktree_marker(root: &Path) -> io::Result<Vec<u8>> {
    marker_v1(root, SpecialEntries::Hash)
}

fn marker_v1(root: &Path, special: SpecialEntries) -> io::Result<Vec<u8>> {
    let mut digest = Sha256::new();
    digest.update(b"riftri-base-content-v1\0");
    hash_tree(
        root,
        &mut digest,
        MarkerVersion::V1,
        special,
        integrity_workers(),
    )?;
    Ok(format!("riftri-base-sha256-v1\n{}\n", hex_lower(digest.finalize())).into_bytes())
}

/// The v2 marker recorded for newly materialized bases: everything v1 covers
/// plus, per entry, metadata the native cloners propagate but Git does not
/// reproduce — the full native Unix mode (setuid, setgid, sticky), every
/// extended attribute name and value (symlinks included), and macOS ACL
/// presence. On Windows only the read-only attribute is covered, matching
/// what the ReFS cloner propagates.
pub(crate) fn marker_v2(root: &Path) -> io::Result<Vec<u8>> {
    let mut digest = Sha256::new();
    digest.update(b"riftri-base-content-v2\0");
    hash_tree(
        root,
        &mut digest,
        MarkerVersion::V2,
        SpecialEntries::Refuse,
        integrity_workers(),
    )?;
    Ok(format!("riftri-base-sha256-v2\n{}\n", hex_lower(digest.finalize())).into_bytes())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MarkerVersion {
    V1,
    V2,
}

/// What a walk does with an entry that is neither a file, a directory, nor a
/// symlink.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SpecialEntries {
    Refuse,
    Hash,
}

/// Where integrity input goes: the running digest itself, or the buffer a
/// worker fills with one entry's input for the digest to take in walk order.
trait IntegritySink {
    fn put(&mut self, bytes: &[u8]);
}

impl IntegritySink for Sha256 {
    fn put(&mut self, bytes: &[u8]) {
        self.update(bytes);
    }
}

impl IntegritySink for Vec<u8> {
    fn put(&mut self, bytes: &[u8]) {
        self.extend_from_slice(bytes);
    }
}

/// Buffers reused across every entry one thread prepares. A representative
/// base has thousands of files, so allocating the file and extended-attribute
/// buffers per entry adds allocator work without adding any isolation: each
/// read fully overwrites the relevant buffer before it is used.
struct HashScratch {
    file_bytes: Vec<u8>,
    #[cfg(unix)]
    xattr_names: Vec<u8>,
    #[cfg(unix)]
    xattr_value: Vec<u8>,
}

impl HashScratch {
    fn new() -> Self {
        Self {
            file_bytes: vec![0; 64 * 1024],
            #[cfg(unix)]
            xattr_names: Vec::with_capacity(64 * 1024),
            #[cfg(unix)]
            xattr_value: Vec::with_capacity(256 * 1024),
        }
    }
}

/// sha2 0.11 digest outputs no longer implement `LowerHex`, so render the
/// canonical lowercase hexadecimal form explicitly.
pub(crate) fn hex_lower(bytes: impl AsRef<[u8]>) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let bytes = bytes.as_ref();
    let mut rendered = String::with_capacity(bytes.len().saturating_mul(2));
    for byte in bytes {
        rendered.push(char::from(HEX[usize::from(byte >> 4)]));
        rendered.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    rendered
}

fn hash_native(value: &OsStr, digest: &mut impl IntegritySink) {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let bytes = value.as_bytes();
        digest.put(&(bytes.len() as u64).to_le_bytes());
        digest.put(bytes);
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        let units = value.encode_wide();
        digest.put(&(units.clone().count() as u64).to_le_bytes());
        for unit in units {
            digest.put(&unit.to_le_bytes());
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use std::ffi::{OsStr, OsString};
    use std::os::windows::ffi::{OsStrExt, OsStringExt};

    use sha2::{Digest, Sha256};

    use super::hash_native;

    fn hash_native_allocating(value: &OsStr, digest: &mut Sha256) {
        let units = value.encode_wide().collect::<Vec<_>>();
        digest.update((units.len() as u64).to_le_bytes());
        for unit in units {
            digest.update(unit.to_le_bytes());
        }
    }

    fn digest_names(names: &[OsString], allocating: bool) -> Vec<u8> {
        let mut digest = Sha256::new();
        for name in names {
            if allocating {
                hash_native_allocating(name, &mut digest);
            } else {
                hash_native(name, &mut digest);
            }
        }
        digest.finalize().to_vec()
    }

    /// Read-only files, wide names, and files on both sides of the read-ahead
    /// limit digest exactly as the sequential walk did.
    #[test]
    fn parallel_walk_matches_the_sequential_walk_on_windows() {
        use super::{
            MAX_INTEGRITY_WORKERS, MarkerVersion, PREREAD_LIMIT, SpecialEntries,
            sequential_reference,
        };
        use std::fs;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        for directory in 0..6 {
            let directory = root.join(format!("directory-{directory}"));
            fs::create_dir_all(directory.join("nested")).unwrap();
            for file in 0..64 {
                fs::write(directory.join(format!("{file:02}")), file.to_string()).unwrap();
            }
        }
        let limit = PREREAD_LIMIT as usize;
        fs::write(root.join("at-limit"), vec![7; limit]).unwrap();
        fs::write(root.join("past-limit"), vec![9; limit + 1]).unwrap();
        fs::write(root.join("unicode-\u{3bb}"), b"native").unwrap();
        let read_only = root.join("read-only");
        fs::write(&read_only, b"locked").unwrap();
        let mut permissions = fs::metadata(&read_only).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&read_only, permissions.clone()).unwrap();

        for (prefix, version, special) in [
            (
                &b"riftri-base-content-v1\0"[..],
                MarkerVersion::V1,
                SpecialEntries::Refuse,
            ),
            (
                &b"riftri-base-content-v1\0"[..],
                MarkerVersion::V1,
                SpecialEntries::Hash,
            ),
            (
                &b"riftri-base-content-v2\0"[..],
                MarkerVersion::V2,
                SpecialEntries::Refuse,
            ),
        ] {
            let expected = sequential_reference::digest(root, prefix, version, special).unwrap();
            for workers in [1, MAX_INTEGRITY_WORKERS] {
                assert_eq!(
                    sequential_reference::parallel(root, prefix, version, special, workers)
                        .unwrap(),
                    expected
                );
            }
        }
        // Let the temporary directory remove the file. This clears only
        // Windows' read-only attribute; no Unix mode bits are involved.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(&read_only, permissions).unwrap();
    }

    #[test]
    fn streamed_native_names_preserve_the_persisted_wide_layout() {
        let values = [
            OsString::from("ascii"),
            OsString::from("emoji-🦀"),
            OsString::from_wide(&[b'x' as u16, 0xd800, b'y' as u16]),
        ];
        assert_eq!(digest_names(&values, false), digest_names(&values, true));
    }
}

/// Hash the metadata a v2 marker covers beyond file contents: the full native
/// Unix mode, extended attributes, and macOS ACL presence. Windows covers the
/// read-only attribute only — the ReFS cloner propagates no other permission
/// metadata from a base into a view. Symlink entries are included: APFS
/// clonefile copies their mode and extended attributes verbatim.
fn hash_v2_metadata(
    path: &Path,
    metadata: &fs::Metadata,
    digest: &mut impl IntegritySink,
    scratch: &mut HashScratch,
) -> io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        digest.put(&metadata.mode().to_le_bytes());
        hash_xattrs(path, digest, scratch)?;
    }
    #[cfg(target_os = "macos")]
    digest.put(&[u8::from(
        riftri_storage::has_macos_acl(path).map_err(io::Error::other)?,
    )]);
    #[cfg(windows)]
    {
        let _ = path;
        let _ = scratch;
        digest.put(&[u8::from(metadata.permissions().readonly())]);
    }
    Ok(())
}

/// Hash every extended attribute name and value without following symlinks,
/// in sorted-name order. The byte layout matches the forced-removal metadata
/// snapshot so both features attest the same facts the same way.
#[cfg(unix)]
fn hash_xattrs(
    path: &Path,
    digest: &mut impl IntegritySink,
    scratch: &mut HashScratch,
) -> io::Result<()> {
    use std::os::unix::ffi::OsStrExt;

    scratch.xattr_names.clear();
    rustix::fs::llistxattr(
        path,
        rustix::buffer::spare_capacity(&mut scratch.xattr_names),
    )
    .map_err(io::Error::from)?;
    let names = sorted_xattr_names(&scratch.xattr_names);
    digest.put(&(names.len() as u64).to_le_bytes());
    for name in names {
        scratch.xattr_value.clear();
        rustix::fs::lgetxattr(
            path,
            OsStr::from_bytes(name),
            rustix::buffer::spare_capacity(&mut scratch.xattr_value),
        )
        .map_err(io::Error::from)?;
        digest.put(&(name.len() as u64).to_le_bytes());
        digest.put(name);
        digest.put(&(scratch.xattr_value.len() as u64).to_le_bytes());
        digest.put(&scratch.xattr_value);
    }
    Ok(())
}

#[cfg(unix)]
fn sorted_xattr_names(buffer: &[u8]) -> Vec<&[u8]> {
    // The list buffer stays fixed while values are read into a separate field.
    // Borrow native bytes to avoid one allocation and copy per attribute name.
    let mut names = buffer
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .collect::<Vec<_>>();
    names.sort_unstable();
    names
}

/// Threads that prepare entries ahead of the digest. Preparing an entry is
/// almost all system calls and reads, which run in parallel; SHA-256 itself
/// runs at gigabytes per second and stays on one thread, in walk order.
const MAX_INTEGRITY_WORKERS: usize = 8;

/// Entries prepared ahead of the one the digest is waiting for, at most.
const PREPARED_AHEAD: usize = 256;

/// Regular files up to this size are read by a worker ahead of the digest.
/// The digest's own thread streams larger ones when their turn comes, so the
/// file bytes held for prepared entries stay under `PREPARED_AHEAD` times this,
/// 32 MiB. Under the v2 scheme each prepared entry also holds its extended
/// attribute values, which the sequential walk read one value at a time.
const PREREAD_LIMIT: u64 = 128 * 1024;

fn integrity_workers() -> usize {
    std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(MAX_INTEGRITY_WORKERS)
}

/// One entry of the canonical walk: preorder, with siblings in the byte order
/// of their native names. This is the order in which the digest takes them.
struct WalkEntry {
    path: PathBuf,
    /// Hashed just before the entry itself; the root has no name.
    name: Option<OsString>,
    /// For an entry listed as a directory, its child count or the error that
    /// listing it returned. `None` for anything listed as another type.
    children: Option<io::Result<u64>>,
}

/// An entry the walk has listed but not yet visited.
enum Pending {
    Root {
        path: PathBuf,
        is_directory: bool,
    },
    /// Siblings share their directory's path, so a directory with a million
    /// entries holds a million names rather than a million full paths.
    Child {
        parent: Arc<Path>,
        name: OsString,
        is_directory: bool,
    },
}

/// Lists directories in digest order without reading any entry's metadata,
/// so that workers can prepare entries while the digest consumes earlier ones.
struct Walk {
    /// Entries still to visit, the next one last.
    pending: Vec<Pending>,
}

impl Walk {
    fn new(root: &Path) -> io::Result<Self> {
        let is_directory = fs::symlink_metadata(root)?.is_dir();
        Ok(Self {
            pending: vec![Pending::Root {
                path: root.to_path_buf(),
                is_directory,
            }],
        })
    }

    fn next_entry(&mut self) -> Option<WalkEntry> {
        let (path, name, is_directory) = match self.pending.pop()? {
            Pending::Root { path, is_directory } => (path, None, is_directory),
            Pending::Child {
                parent,
                name,
                is_directory,
            } => (parent.join(&name), Some(name), is_directory),
        };
        let children = is_directory.then(|| self.list(&path));
        Some(WalkEntry {
            path,
            name,
            children,
        })
    }

    fn list(&mut self, directory: &Path) -> io::Result<u64> {
        let mut children = fs::read_dir(directory)?
            .map(|entry| {
                entry.map(|entry| {
                    // A type the listing cannot report counts as a leaf. The
                    // worker's own lstat then decides, and an entry that turns
                    // out to be a directory is reported as changed.
                    let is_directory = entry.file_type().is_ok_and(|kind| kind.is_dir());
                    (entry.file_name(), is_directory)
                })
            })
            .collect::<io::Result<Vec<_>>>()?;
        children.sort_unstable_by(|left, right| left.0.cmp(&right.0));
        let count = children.len() as u64;
        let parent = Arc::<Path>::from(directory);
        self.pending
            .extend(
                children
                    .into_iter()
                    .rev()
                    .map(|(name, is_directory)| Pending::Child {
                        parent: Arc::clone(&parent),
                        name,
                        is_directory,
                    }),
            );
        Ok(count)
    }
}

/// Everything the digest takes for one entry, in order, prepared off the
/// digest's thread.
struct EntryInput {
    bytes: Vec<u8>,
    /// A regular file larger than [`PREREAD_LIMIT`] and its length from
    /// `lstat`: the digest streams its bytes itself, right after `bytes`.
    streamed: Option<(PathBuf, u64)>,
}

/// The listing and `lstat` are two observations of one entry. When they
/// disagree about whether it is a directory, the tree changed during the walk.
fn changed_while_reading() -> io::Error {
    io::Error::other(ChangedWhileReading)
}

fn entry_input(
    entry: WalkEntry,
    version: MarkerVersion,
    special: SpecialEntries,
    scratch: &mut HashScratch,
) -> io::Result<EntryInput> {
    let WalkEntry {
        path,
        name,
        children,
    } = entry;
    let mut bytes = Vec::new();
    if let Some(name) = &name {
        hash_native(name, &mut bytes);
    }
    let metadata = fs::symlink_metadata(&path)?;
    if version == MarkerVersion::V2 {
        hash_v2_metadata(&path, &metadata, &mut bytes, scratch)?;
    }
    if metadata.file_type().is_symlink() {
        if children.is_some() {
            return Err(changed_while_reading());
        }
        bytes.put(b"link");
        hash_native(fs::read_link(&path)?.as_os_str(), &mut bytes);
        return Ok(EntryInput {
            bytes,
            streamed: None,
        });
    }
    if version == MarkerVersion::V1 {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            bytes.put(&(metadata.permissions().mode() & 0o777).to_le_bytes());
        }
        #[cfg(windows)]
        bytes.put(&[u8::from(metadata.permissions().readonly())]);
    }

    let mut streamed = None;
    if metadata.is_dir() {
        let Some(children) = children else {
            return Err(changed_while_reading());
        };
        bytes.put(b"directory");
        bytes.put(&children?.to_le_bytes());
    } else if children.is_some() {
        return Err(changed_while_reading());
    } else if metadata.is_file() {
        bytes.put(b"file");
        bytes.put(&metadata.len().to_le_bytes());
        if metadata.len() <= PREREAD_LIMIT {
            hash_file_bytes(&path, metadata.len(), &mut bytes, &mut scratch.file_bytes)?;
        } else {
            streamed = Some((path, metadata.len()));
        }
    } else if special == SpecialEntries::Hash {
        bytes.put(b"special");
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            bytes.put(&metadata.mode().to_le_bytes());
            bytes.put(&metadata.rdev().to_le_bytes());
        }
    } else {
        return Err(io::Error::other("unsupported entry in immutable base"));
    }
    Ok(EntryInput { bytes, streamed })
}

/// The walk with no worker threads: each entry is prepared, then taken.
fn hash_inline(
    walk: &mut Walk,
    digest: &mut Sha256,
    version: MarkerVersion,
    special: SpecialEntries,
    scratch: &mut HashScratch,
) -> io::Result<()> {
    while let Some(entry) = walk.next_entry() {
        let input = entry_input(entry, version, special, scratch)?;
        take_input(digest, input, &mut scratch.file_bytes)?;
    }
    Ok(())
}

fn take_input(digest: &mut Sha256, input: EntryInput, buffer: &mut [u8]) -> io::Result<()> {
    digest.update(&input.bytes);
    if let Some((path, length)) = input.streamed {
        hash_file_bytes(&path, length, digest, buffer)?;
    }
    Ok(())
}

/// Feed `root` to `digest` in walk order. Up to `workers` threads read entry
/// metadata and file bytes ahead of the digest, which takes every prepared
/// input in exactly the order and form a sequential walk would, so the marker
/// is byte-for-byte the same. The first failure in walk order is returned.
fn hash_tree(
    root: &Path,
    digest: &mut Sha256,
    version: MarkerVersion,
    special: SpecialEntries,
    workers: usize,
) -> io::Result<()> {
    let mut walk = Walk::new(root)?;
    let mut scratch = HashScratch::new();
    if workers <= 1 {
        return hash_inline(&mut walk, digest, version, special, &mut scratch);
    }

    let stop = AtomicBool::new(false);
    let (job_sender, jobs) = mpsc::channel::<(usize, WalkEntry)>();
    let jobs = Mutex::new(jobs);
    let (result_sender, results) = mpsc::channel::<(usize, io::Result<EntryInput>)>();
    // The queue's sender moves into the scope closure, so it closes when the
    // closure ends, even by unwinding, and every worker can then exit.
    std::thread::scope(|scope| {
        let job_sender = job_sender;
        let (jobs, stop) = (&jobs, &stop);
        let mut spawned = 0_usize;
        for _ in 0..workers {
            let result_sender = result_sender.clone();
            let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                let mut scratch = HashScratch::new();
                while !stop.load(Ordering::Acquire) {
                    // Hold the queue only while receiving one entry.
                    let Ok(Ok((index, entry))) = jobs.lock().map(|jobs| jobs.recv()) else {
                        break;
                    };
                    // A panic must still answer for its entry: the digest
                    // waits for entries in order and would otherwise wait
                    // forever. The panic hook has already reported it.
                    let input = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        entry_input(entry, version, special, &mut scratch)
                    }));
                    let panicked = input.is_err();
                    let input = input
                        .unwrap_or_else(|_| Err(io::Error::other("integrity worker panicked")));
                    if result_sender.send((index, input)).is_err() || panicked {
                        break;
                    }
                }
            });
            // A thread the system refuses only costs parallelism. With none at
            // all, the digest prepares every entry itself, which feeds it the
            // same input in the same order.
            if worker.is_err() {
                break;
            }
            spawned += 1;
        }
        drop(result_sender);
        if spawned == 0 {
            return hash_inline(&mut walk, digest, version, special, &mut scratch);
        }

        let mut prepared = BTreeMap::new();
        let (mut sent, mut taken) = (0_usize, 0_usize);
        let mut listing = true;
        let outcome = 'digest: loop {
            while listing && sent < taken + PREPARED_AHEAD {
                let Some(entry) = walk.next_entry() else {
                    listing = false;
                    break;
                };
                if job_sender.send((sent, entry)).is_err() {
                    break 'digest Err(io::Error::other("integrity workers stopped"));
                }
                sent += 1;
            }
            if taken == sent {
                break Ok(());
            }
            let Ok((index, input)) = results.recv() else {
                break Err(io::Error::other("integrity workers stopped"));
            };
            prepared.insert(index, input);
            while let Some(input) = prepared.remove(&taken) {
                taken += 1;
                if let Err(error) =
                    input.and_then(|input| take_input(digest, input, &mut scratch.file_bytes))
                {
                    break 'digest Err(error);
                }
            }
        };
        // Workers finish at most the entry each holds, then see the stop flag
        // or the closed queue. The scope joins them before returning.
        stop.store(true, Ordering::Release);
        drop(job_sender);
        outcome
    })
}

/// Hash a regular file's bytes. The caller owns one heap buffer for the whole
/// operation instead of reserving 64 KiB of stack per call.
#[inline(never)]
fn hash_file_bytes(
    path: &Path,
    expected_length: u64,
    digest: &mut impl IntegritySink,
    buffer: &mut [u8],
) -> io::Result<()> {
    let mut file = open_regular(path)?;
    hash_reader_bytes(&mut file, expected_length, digest, buffer)
}

fn hash_reader_bytes(
    file: &mut impl Read,
    expected_length: u64,
    digest: &mut impl IntegritySink,
    buffer: &mut [u8],
) -> io::Result<()> {
    let mut length = 0;
    loop {
        // One extra byte proves growth. Do not hash an arbitrarily enlarged
        // file (or chase a writer) after the snapshot is already invalid.
        let remaining = expected_length - length;
        let limit = remaining.saturating_add(1).min(buffer.len() as u64) as usize;
        let count = file.read(&mut buffer[..limit])?;
        if count == 0 {
            break;
        }
        if count as u64 > remaining {
            return Err(io::Error::other(ChangedWhileReading));
        }
        length += count as u64;
        digest.put(&buffer[..count]);
    }
    if length != expected_length {
        return Err(io::Error::other(ChangedWhileReading));
    }
    Ok(())
}

/// A file's length changed between its metadata and the end of reading it:
/// something wrote to it during the walk. Typed so a caller walking a live
/// worktree can tell a concurrent change from a real I/O failure.
#[derive(Debug)]
pub(crate) struct ChangedWhileReading;

impl std::fmt::Display for ChangedWhileReading {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("integrity input changed while reading")
    }
}

impl std::error::Error for ChangedWhileReading {}

/// The sequential, recursive walk the parallel one replaced, kept verbatim as
/// the oracle: every marker must stay byte-for-byte what it computed, because
/// completion markers and removal snapshots on disk were written by it.
#[cfg(test)]
mod sequential_reference {
    use super::*;

    pub(super) fn digest(
        root: &Path,
        prefix: &[u8],
        version: MarkerVersion,
        special: SpecialEntries,
    ) -> io::Result<Vec<u8>> {
        let mut digest = Sha256::new();
        digest.update(prefix);
        hash_entry(root, &mut digest, version, special, &mut HashScratch::new())?;
        Ok(digest.finalize().to_vec())
    }

    pub(super) fn hash_entry(
        path: &Path,
        digest: &mut Sha256,
        version: MarkerVersion,
        special: SpecialEntries,
        scratch: &mut HashScratch,
    ) -> io::Result<()> {
        let metadata = fs::symlink_metadata(path)?;
        if version == MarkerVersion::V2 {
            hash_v2_metadata(path, &metadata, digest, scratch)?;
        }
        if metadata.file_type().is_symlink() {
            digest.update(b"link");
            hash_native(fs::read_link(path)?.as_os_str(), digest);
            return Ok(());
        }
        if version == MarkerVersion::V1 {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                digest.update((metadata.permissions().mode() & 0o777).to_le_bytes());
            }
            #[cfg(windows)]
            digest.update([u8::from(metadata.permissions().readonly())]);
        }

        if metadata.is_dir() {
            digest.update(b"directory");
            let mut entries = fs::read_dir(path)?
                .map(|entry| entry.map(|entry| entry.file_name()))
                .collect::<io::Result<Vec<_>>>()?;
            entries.sort_unstable();
            digest.update((entries.len() as u64).to_le_bytes());
            let mut child = path.to_path_buf();
            for name in entries {
                hash_native(&name, digest);
                child.push(name);
                hash_entry(&child, digest, version, special, scratch)?;
                child.pop();
            }
        } else if metadata.is_file() {
            digest.update(b"file");
            digest.update(metadata.len().to_le_bytes());
            hash_file_bytes(path, metadata.len(), digest, &mut scratch.file_bytes)?;
        } else if special == SpecialEntries::Hash {
            digest.update(b"special");
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                digest.update(metadata.mode().to_le_bytes());
                digest.update(metadata.rdev().to_le_bytes());
            }
        } else {
            return Err(io::Error::other("unsupported entry in immutable base"));
        }
        Ok(())
    }

    /// The parallel walk's digest with an explicit worker count.
    pub(super) fn parallel(
        root: &Path,
        prefix: &[u8],
        version: MarkerVersion,
        special: SpecialEntries,
        workers: usize,
    ) -> io::Result<Vec<u8>> {
        let mut digest = Sha256::new();
        digest.update(prefix);
        hash_tree(root, &mut digest, version, special, workers)?;
        Ok(digest.finalize().to_vec())
    }
}

#[cfg(test)]
#[path = "bounded_integrity_tests.rs"]
mod bounded_integrity_tests;

#[cfg(all(test, unix))]
#[path = "base_integrity_hegel_tests.rs"]
mod hegel_tests;

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::time::Instant;

    #[test]
    fn directory_walk_matches_legacy_path_sorting() {
        fn legacy(
            path: &Path,
            digest: &mut Sha256,
            version: MarkerVersion,
            scratch: &mut HashScratch,
        ) {
            let metadata = fs::symlink_metadata(path).unwrap();
            if !metadata.is_dir() {
                super::sequential_reference::hash_entry(
                    path,
                    digest,
                    version,
                    SpecialEntries::Hash,
                    scratch,
                )
                .unwrap();
                return;
            }
            if version == MarkerVersion::V2 {
                hash_v2_metadata(path, &metadata, digest, scratch).unwrap();
            } else {
                digest.update((metadata.permissions().mode() & 0o777).to_le_bytes());
            }
            digest.update(b"directory");
            let mut entries = fs::read_dir(path)
                .unwrap()
                .map(|entry| {
                    let entry = entry.unwrap();
                    (entry.file_name(), entry.path())
                })
                .collect::<Vec<_>>();
            entries.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
            digest.update((entries.len() as u64).to_le_bytes());
            for (name, child) in entries {
                hash_native(&name, digest);
                legacy(&child, digest, version, scratch);
            }
        }
        let fixture = tempfile::tempdir().unwrap();
        for directory in ["z", "a/nested", "empty"] {
            fs::create_dir_all(fixture.path().join(directory)).unwrap();
        }
        for i in (0..128).rev() {
            fs::write(fixture.path().join(format!("a/nested/{i:03}")), b"payload").unwrap();
        }
        #[cfg(target_os = "linux")]
        fs::write(
            fixture
                .path()
                .join(std::ffi::OsString::from_vec(b"raw-\xff".to_vec())),
            b"native",
        )
        .unwrap();
        fs::write(fixture.path().join("unicode-λ"), b"native").unwrap();
        symlink("../a", fixture.path().join("z/link")).unwrap();
        for version in [MarkerVersion::V1, MarkerVersion::V2] {
            let mut expected = Sha256::new();
            let mut actual = Sha256::new();
            let mut scratch = HashScratch::new();
            legacy(fixture.path(), &mut expected, version, &mut scratch);
            hash_tree(
                fixture.path(),
                &mut actual,
                version,
                SpecialEntries::Hash,
                integrity_workers(),
            )
            .unwrap();
            assert_eq!(actual.finalize(), expected.finalize());
        }
    }

    const SCHEMES: [(&[u8], MarkerVersion, SpecialEntries); 3] = [
        (
            b"riftri-base-content-v1\0",
            MarkerVersion::V1,
            SpecialEntries::Refuse,
        ),
        (
            b"riftri-base-content-v1\0",
            MarkerVersion::V1,
            SpecialEntries::Hash,
        ),
        (
            b"riftri-base-content-v2\0",
            MarkerVersion::V2,
            SpecialEntries::Refuse,
        ),
    ];

    fn assert_matches_sequential_walk(root: &Path) {
        for (prefix, version, special) in SCHEMES {
            let expected = sequential_reference::digest(root, prefix, version, special)
                .expect("sequential digest");
            for workers in [1, 2, 3, MAX_INTEGRITY_WORKERS] {
                assert_eq!(
                    sequential_reference::parallel(root, prefix, version, special, workers)
                        .expect("parallel digest"),
                    expected,
                    "{workers} workers diverged from the sequential walk"
                );
            }
        }
    }

    #[test]
    fn parallel_walk_feeds_the_digest_exactly_what_the_sequential_walk_did() {
        #[cfg(target_os = "macos")]
        const ATTRIBUTE: &str = "com.riftri.parallel-walk-test";
        #[cfg(not(target_os = "macos"))]
        const ATTRIBUTE: &str = "user.riftri.parallel-walk-test";

        let fixture = tempfile::tempdir().expect("fixture");
        let root = fixture.path();
        // More entries than are ever prepared ahead, spread over directories,
        // so the bounded window refills many times and siblings interleave.
        for directory in 0..12 {
            let directory = root.join(format!("directory-{directory:02}"));
            fs::create_dir_all(directory.join("nested/deeper")).unwrap();
            for file in (0..48).rev() {
                fs::write(directory.join(format!("{file:02}")), file.to_string()).unwrap();
            }
            fs::write(directory.join("nested/deeper/leaf"), b"leaf").unwrap();
        }
        // Files on both sides of the read-ahead limit, including empty.
        let limit = PREREAD_LIMIT as usize;
        for (name, length) in [
            ("empty", 0),
            ("at-limit", limit),
            ("past-limit", limit + 1),
            ("large", 3 * limit + 17),
        ] {
            let bytes = (0..length)
                .map(|index| (index % 251) as u8)
                .collect::<Vec<_>>();
            fs::write(root.join(name), bytes).unwrap();
        }
        fs::create_dir(root.join("empty-directory")).unwrap();
        fs::write(root.join("tool"), b"#!/bin/sh\n").unwrap();
        fs::set_permissions(root.join("tool"), fs::Permissions::from_mode(0o4755)).unwrap();
        symlink("tool", root.join("link-to-file")).unwrap();
        symlink("directory-00", root.join("link-to-directory")).unwrap();
        symlink("absent", root.join("dangling")).unwrap();
        fs::write(root.join("unicode-\u{3bb}"), b"native").unwrap();
        #[cfg(target_os = "linux")]
        fs::write(
            root.join(std::ffi::OsString::from_vec(b"raw-\xff".to_vec())),
            b"native",
        )
        .unwrap();
        for path in [root.join("tool"), root.join("directory-03")] {
            rustix::fs::setxattr(&path, ATTRIBUTE, b"value", rustix::fs::XattrFlags::empty())
                .expect("set xattr");
        }

        assert_matches_sequential_walk(root);
    }

    /// A tree whose v1 digest depends only on what this function writes:
    /// every mode is set explicitly, so the umask cannot leak in. It spans
    /// more entries than the walk prepares ahead and a file the digest
    /// streams itself.
    fn golden_tree(root: &Path) {
        let file = |relative: &str, bytes: &[u8], mode: u32| {
            let path = root.join(relative);
            fs::write(&path, bytes).unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
        };
        for directory in ["bin", "many", "z dir/nested"] {
            fs::create_dir_all(root.join(directory)).unwrap();
        }
        file("a.txt", b"alpha\n", 0o644);
        file("bin/run.sh", b"#!/bin/sh\nexit 0\n", 0o755);
        file("caf\u{e9}.txt", "caf\u{e9}\n".as_bytes(), 0o600);
        file("empty", b"", 0o644);
        file("z dir/nested/deep.txt", b"deep\n", 0o444);
        let large = (0..200 * 1024_u32)
            .map(|index| (index % 251) as u8)
            .collect::<Vec<_>>();
        file("z dir/large.bin", &large, 0o640);
        for index in 0..300 {
            file(
                &format!("many/f{index:03}"),
                index.to_string().as_bytes(),
                0o644,
            );
        }
        symlink("a.txt", root.join("link")).unwrap();
        symlink("../missing", root.join("z dir/dangling")).unwrap();
        for directory in ["", "bin", "many", "z dir", "z dir/nested"] {
            fs::set_permissions(root.join(directory), fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// The v1 markers of [`golden_tree`], recorded by the sequential walk this
    /// one replaced. Persisted markers compose these bytes, so they must never
    /// change.
    const GOLDEN_V1: &str = "f13a01a5f21549c937ac8279f77b77c3244d2f8aefd82bed04cb3539a0f908a2";
    const GOLDEN_V1_WITH_FIFO: &str =
        "c067765f19248367ec606382ad2151dbbae0331ddba86daa735cfc7d54a00c75";

    #[test]
    fn markers_keep_the_values_the_sequential_walk_recorded() {
        let fixture = tempfile::tempdir().expect("fixture");
        let root = fixture.path();
        golden_tree(root);
        let text = |marker: io::Result<Vec<u8>>| String::from_utf8(marker.unwrap()).unwrap();
        let expected = format!("riftri-base-sha256-v1\n{GOLDEN_V1}\n");
        assert_eq!(text(marker(root)), expected);
        assert_eq!(text(worktree_marker(root)), expected);
        for workers in [1, 2, 3, MAX_INTEGRITY_WORKERS] {
            for special in [SpecialEntries::Refuse, SpecialEntries::Hash] {
                let digest = sequential_reference::parallel(
                    root,
                    b"riftri-base-content-v1\0",
                    MarkerVersion::V1,
                    special,
                    workers,
                )
                .unwrap();
                assert_eq!(hex_lower(digest), GOLDEN_V1, "{workers} workers");
            }
        }

        let fifo = root.join("z dir/fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .expect("run mkfifo")
                .success()
        );
        fs::set_permissions(&fifo, fs::Permissions::from_mode(0o600)).unwrap();
        assert_eq!(
            text(worktree_marker(root)),
            format!("riftri-base-sha256-v1\n{GOLDEN_V1_WITH_FIFO}\n")
        );
        for workers in [1, 2, 3, MAX_INTEGRITY_WORKERS] {
            assert_eq!(
                hex_lower(worktree_marker_digest_with(root, workers)),
                GOLDEN_V1_WITH_FIFO,
                "{workers} workers"
            );
        }
    }

    #[test]
    fn parallel_walk_matches_the_sequential_walk_for_a_root_that_is_not_a_directory() {
        let fixture = tempfile::tempdir().expect("fixture");
        let file = fixture.path().join("file");
        fs::write(&file, b"contents").unwrap();
        let link = fixture.path().join("link");
        symlink("file", &link).unwrap();
        let fifo = fixture.path().join("fifo");
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .expect("run mkfifo")
                .success()
        );
        assert_matches_sequential_walk(&file);
        assert_matches_sequential_walk(&link);
        let expected = sequential_reference::digest(
            &fifo,
            b"riftri-base-content-v1\0",
            MarkerVersion::V1,
            SpecialEntries::Hash,
        )
        .unwrap();
        assert_eq!(worktree_marker_digest(&fifo), expected);
    }

    fn worktree_marker_digest(root: &Path) -> Vec<u8> {
        worktree_marker_digest_with(root, MAX_INTEGRITY_WORKERS)
    }

    fn worktree_marker_digest_with(root: &Path, workers: usize) -> Vec<u8> {
        sequential_reference::parallel(
            root,
            b"riftri-base-content-v1\0",
            MarkerVersion::V1,
            SpecialEntries::Hash,
            workers,
        )
        .unwrap()
    }

    /// A worktree marker hashes a FIFO; a base marker stops at the first
    /// unsupported entry in walk order even with many entries prepared after
    /// it, and reports the same refusal the sequential walk did.
    #[test]
    fn parallel_walk_reports_the_first_failure_in_walk_order() {
        let fixture = tempfile::tempdir().expect("fixture");
        let root = fixture.path();
        fs::create_dir(root.join("a")).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(root.join("a/socket-stand-in"))
                .status()
                .expect("run mkfifo")
                .success()
        );
        fs::create_dir(root.join("b")).unwrap();
        for file in 0..(2 * PREPARED_AHEAD) {
            fs::write(root.join(format!("b/{file:04}")), b"after").unwrap();
        }
        let expected = sequential_reference::digest(
            root,
            b"riftri-base-content-v1\0",
            MarkerVersion::V1,
            SpecialEntries::Hash,
        )
        .unwrap();
        assert_eq!(worktree_marker_digest(root), expected);
        for workers in [1, MAX_INTEGRITY_WORKERS] {
            for version in [MarkerVersion::V1, MarkerVersion::V2] {
                let error = hash_tree(
                    root,
                    &mut Sha256::new(),
                    version,
                    SpecialEntries::Refuse,
                    workers,
                )
                .expect_err("a FIFO was accepted in an immutable base");
                assert_eq!(error.to_string(), "unsupported entry in immutable base");
            }
        }
    }

    /// The listing and `lstat` observe each entry separately. If they disagree
    /// about whether it is a directory, the tree changed during the walk, which
    /// live-worktree callers must be able to tell from an I/O failure.
    #[test]
    fn listing_and_lstat_disagreement_is_a_change_during_the_walk() {
        let fixture = tempfile::tempdir().expect("fixture");
        let file = fixture.path().join("file");
        fs::write(&file, b"contents").unwrap();
        let directory = fixture.path().join("directory");
        fs::create_dir(&directory).unwrap();
        let link = fixture.path().join("link");
        symlink("directory", &link).unwrap();
        for (path, listed_as_directory) in [(&file, true), (&link, true), (&directory, false)] {
            for version in [MarkerVersion::V1, MarkerVersion::V2] {
                let entry = WalkEntry {
                    path: path.clone(),
                    name: Some("entry".into()),
                    children: listed_as_directory.then_some(Ok(0)),
                };
                let error = match entry_input(
                    entry,
                    version,
                    SpecialEntries::Refuse,
                    &mut HashScratch::new(),
                ) {
                    Ok(_) => panic!("{} was accepted as listed", path.display()),
                    Err(error) => error,
                };
                assert!(
                    error
                        .get_ref()
                        .is_some_and(|inner| inner.is::<ChangedWhileReading>()),
                    "{}: {error}",
                    path.display()
                );
            }
        }
    }

    /// Repeatable microbenchmark for the many-file immutable-base integrity
    /// path. Kept threshold-free because filesystem caches and host load move
    /// absolute timings; before/after work should compare alternating release
    /// builds on the same fixture and retain every sample.
    #[test]
    #[ignore = "manual release-mode immutable-base integrity benchmark"]
    fn reports_many_file_integrity_latency() {
        const DIRECTORIES: usize = 96;
        const FILES_PER_DIRECTORY: usize = 64;
        const PAYLOAD_BYTES: usize = 12 * 1024;
        const ROUNDS: usize = 5;

        let fixture = tempfile::tempdir().expect("fixture");
        let payload = vec![b'x'; PAYLOAD_BYTES];
        for directory in 0..DIRECTORIES {
            let directory = fixture.path().join(format!("directory-{directory:03}"));
            fs::create_dir(&directory).expect("benchmark directory");
            for file in 0..FILES_PER_DIRECTORY {
                fs::write(directory.join(format!("file-{file:03}")), &payload)
                    .expect("benchmark file");
            }
        }

        let expected = marker_v2(fixture.path()).expect("warm integrity marker");
        let mut samples = Vec::with_capacity(ROUNDS);
        for _ in 0..ROUNDS {
            let started = Instant::now();
            assert_eq!(marker_v2(fixture.path()).unwrap(), expected);
            samples.push(started.elapsed().as_micros());
        }
        let mut sorted = samples.clone();
        sorted.sort_unstable();
        println!(
            "RIFTRI_INTEGRITY_BENCHMARK files={} logical_bytes={} marker={} median_microseconds={} samples_microseconds={samples:?}",
            DIRECTORIES * FILES_PER_DIRECTORY,
            DIRECTORIES * FILES_PER_DIRECTORY * PAYLOAD_BYTES,
            String::from_utf8_lossy(&expected).replace('\n', ":"),
            sorted[ROUNDS / 2],
        );
    }

    /// Every recursion level used to reserve the 64 KiB read buffer on the
    /// stack, so a tree a few hundred directories deep, which Git checks out
    /// without trouble, aborted Riftri with a stack overflow mid-add.
    #[test]
    fn integrity_hashes_a_very_deep_tree() {
        let fixture = tempfile::tempdir().expect("fixture");
        let mut deepest = fixture.path().to_path_buf();
        for _ in 0..300 {
            deepest.push("n");
        }
        fs::create_dir_all(&deepest).expect("deep tree");
        fs::write(deepest.join("leaf"), b"leaf\n").expect("leaf");

        // Test threads get a 2 MiB stack, a quarter of the main thread's.
        let first = marker(fixture.path()).expect("digest a deep tree");
        assert_eq!(marker(fixture.path()).unwrap(), first);
    }

    #[test]
    fn integrity_covers_bytes_names_modes_and_link_targets() {
        let fixture = tempfile::tempdir().expect("fixture");
        let path = fixture.path().join("file");
        fs::write(&path, b"one").expect("file");
        let original = marker(fixture.path()).expect("digest");
        fs::write(&path, b"two").expect("same-length corruption");
        assert_ne!(marker(fixture.path()).unwrap(), original);
        fs::write(&path, b"one").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_ne!(marker(fixture.path()).unwrap(), original);
        let link = fixture.path().join("link");
        symlink("first", &link).unwrap();
        let linked = marker(fixture.path()).unwrap();
        fs::remove_file(&link).unwrap();
        symlink("second", &link).unwrap();
        assert_ne!(marker(fixture.path()).unwrap(), linked);
        fs::remove_file(&link).unwrap();
        let named = marker(fixture.path()).unwrap();
        fs::rename(path, fixture.path().join("renamed")).unwrap();
        assert_ne!(marker(fixture.path()).unwrap(), named);
        let mut native = Sha256::new();
        let mut lossy = Sha256::new();
        hash_native(
            &std::ffi::OsString::from_vec(b"file-\xff".to_vec()),
            &mut native,
        );
        hash_native(OsStr::new("file-\u{fffd}"), &mut lossy);
        assert_ne!(native.finalize(), lossy.finalize());
    }

    #[test]
    fn xattr_names_borrow_original_bytes_in_sorted_order() {
        let bytes = b"z\0\0a\0\xff\0";
        let names = super::sorted_xattr_names(bytes);
        assert_eq!(names, vec![&b"a"[..], &b"z"[..], &b"\xff"[..]]);
        for (name, offset) in names.iter().zip([3, 0, 5]) {
            assert_eq!(
                name.as_ptr(),
                bytes[offset..].as_ptr(),
                "name must not be copied"
            );
        }
        assert!(super::sorted_xattr_names(b"").is_empty());
    }

    #[test]
    fn xattr_digest_preserves_the_owned_name_layout() {
        use std::os::unix::ffi::OsStrExt;
        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("file");
        fs::write(&path, b"contents").unwrap();
        #[cfg(target_os = "macos")]
        let prefix = "com.riftri";
        #[cfg(not(target_os = "macos"))]
        let prefix = "user.riftri";
        for (suffix, value) in [
            ("z", &b"\0\xffbinary"[..]),
            ("a", &b""[..]),
            ("unicode-\u{e9}", &b"value"[..]),
        ] {
            let name = format!("{prefix}.{suffix}");
            rustix::fs::setxattr(&path, name.as_str(), value, rustix::fs::XattrFlags::empty())
                .unwrap();
        }
        // Independent reference retains the previous owned-name implementation.
        let mut buffer = Vec::with_capacity(64 * 1024);
        rustix::fs::llistxattr(&path, rustix::buffer::spare_capacity(&mut buffer)).unwrap();
        let mut names = buffer
            .split(|b| *b == 0)
            .filter(|n| !n.is_empty())
            .map(<[u8]>::to_vec)
            .collect::<Vec<_>>();
        names.sort_unstable();
        assert!(names.len() >= 3);
        let mut expected = Sha256::new();
        expected.update((names.len() as u64).to_le_bytes());
        for name in names {
            let mut value = Vec::with_capacity(256 * 1024);
            rustix::fs::lgetxattr(
                &path,
                OsStr::from_bytes(&name),
                rustix::buffer::spare_capacity(&mut value),
            )
            .unwrap();
            expected.update((name.len() as u64).to_le_bytes());
            expected.update(&name);
            expected.update((value.len() as u64).to_le_bytes());
            expected.update(value);
        }
        let mut actual = Sha256::new();
        let mut scratch = super::HashScratch::new();
        super::hash_xattrs(&path, &mut actual, &mut scratch).unwrap();
        assert_eq!(actual.finalize(), expected.finalize());
        assert!(
            super::hash_xattrs(
                &fixture.path().join("missing"),
                &mut Sha256::new(),
                &mut scratch
            )
            .is_err()
        );
    }

    #[test]
    fn v2_integrity_covers_special_bits_and_xattrs_that_v1_ignores() {
        #[cfg(target_os = "macos")]
        const ATTRIBUTE: &str = "com.riftri.base-integrity-test";
        #[cfg(not(target_os = "macos"))]
        const ATTRIBUTE: &str = "user.riftri.base-integrity-test";

        let fixture = tempfile::tempdir().expect("fixture");
        let path = fixture.path().join("tool");
        fs::write(&path, b"#!/bin/sh\n").expect("file");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        let v1 = marker(fixture.path()).expect("v1 digest");
        let v2 = marker_v2(fixture.path()).expect("v2 digest");
        assert!(v1.starts_with(MARKER_V1_PREFIX));
        assert!(v2.starts_with(MARKER_V2_PREFIX));

        // A setuid bit leaves mode & 0o777 unchanged: invisible to v1.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o4755)).unwrap();
        assert_eq!(marker(fixture.path()).unwrap(), v1);
        assert_ne!(marker_v2(fixture.path()).unwrap(), v2);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(marker_v2(fixture.path()).unwrap(), v2);

        // A sticky bit on the root directory is equally invisible to v1.
        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o1755)).unwrap();
        assert_eq!(marker(fixture.path()).unwrap(), v1);
        assert_ne!(marker_v2(fixture.path()).unwrap(), v2);
        fs::set_permissions(fixture.path(), fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(marker_v2(fixture.path()).unwrap(), v2);

        // Extended attribute names and values are covered by v2 only.
        rustix::fs::setxattr(
            &path,
            ATTRIBUTE,
            b"injected",
            rustix::fs::XattrFlags::empty(),
        )
        .expect("set xattr");
        assert_eq!(marker(fixture.path()).unwrap(), v1);
        let with_attribute = marker_v2(fixture.path()).unwrap();
        assert_ne!(with_attribute, v2);
        rustix::fs::setxattr(
            &path,
            ATTRIBUTE,
            b"changed",
            rustix::fs::XattrFlags::empty(),
        )
        .expect("change xattr value");
        assert_ne!(marker_v2(fixture.path()).unwrap(), with_attribute);
        rustix::fs::removexattr(&path, ATTRIBUTE).expect("remove xattr");
        assert_eq!(marker_v2(fixture.path()).unwrap(), v2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn v2_integrity_covers_macos_acl_presence() {
        let fixture = tempfile::tempdir().expect("fixture");
        let path = fixture.path().join("file");
        fs::write(&path, b"contents\n").expect("file");
        let v1 = marker(fixture.path()).expect("v1 digest");
        let v2 = marker_v2(fixture.path()).expect("v2 digest");
        assert!(
            std::process::Command::new("chmod")
                .args(["+a", "everyone deny write"])
                .arg(&path)
                .status()
                .expect("run chmod +a")
                .success()
        );
        assert_eq!(marker(fixture.path()).unwrap(), v1);
        assert_ne!(marker_v2(fixture.path()).unwrap(), v2);
    }
}
