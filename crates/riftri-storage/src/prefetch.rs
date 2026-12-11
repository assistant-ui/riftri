//! Read a new view's files ahead of Git, while Git reads them.
//!
//! macOS caches file data per file, not per disk block. An APFS clone shares
//! its base's blocks but none of the base's cached pages, so every file in a
//! new view starts cold. Git's index refresh reads the files one at a time,
//! and each read waits on the disk. [`Prefetch`] reads the same files on
//! several threads while Git runs, in the order Git reads them, so Git mostly
//! finds them in memory.
//!
//! The files are read with ordinary `read` calls. Pages read that way are
//! cached like Git's own reads. Kernel read-ahead (`F_RDADVISE`) was measured
//! and rejected: macOS keeps those pages on a speculative queue capped at a
//! small share of memory, so with several adds at once it dropped them before
//! Git got to them, and the adds read their files from disk twice.
//!
//! Nothing in the tree changes, and an entry that cannot be listed or opened
//! is skipped. The walk lists each directory and closes it before descending,
//! so it holds one directory handle at a time. Entries are typed by `readdir`
//! and files are opened with `O_NOFOLLOW`, so a symlink is never followed.

use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::JoinHandle;

use crate::PrefetchSummary;

/// Stop reading once this many bytes have been read. Git consumes the files
/// as they are read, but a tree much larger than memory would otherwise push
/// out the files Git is about to read.
pub(crate) const BUDGET_BYTES: u64 = 1 << 30;

/// Reads a tree's files on background threads until it is finished or
/// dropped. See [`crate::TreePrefetch`].
pub(crate) struct Prefetch {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<PrefetchSummary>>,
}

impl Prefetch {
    pub(crate) fn start(root: &Path, workers: usize, budget: u64) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let stop = Arc::clone(&stop);
            let root = root.to_path_buf();
            std::thread::Builder::new()
                .name("riftri-prefetch".to_owned())
                .spawn(move || read_tree(&root, workers, budget, &stop))
                .ok()
        };
        Self { stop, thread }
    }

    pub(crate) fn finish(mut self) -> PrefetchSummary {
        self.stop_and_join()
    }

    fn stop_and_join(&mut self) -> PrefetchSummary {
        self.stop.store(true, Ordering::Relaxed);
        self.thread
            .take()
            .and_then(|thread| thread.join().ok())
            .unwrap_or_default()
    }
}

impl Drop for Prefetch {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

/// Read every regular file under `root`, in Git's index order, on up to
/// `workers` threads, until `stop` is set or `budget` bytes are reserved.
pub(crate) fn read_tree(
    root: &Path,
    workers: usize,
    budget: u64,
    stop: &AtomicBool,
) -> PrefetchSummary {
    let mut files = regular_files(root, stop);
    // Git orders index entries by their full path's bytes. Every path here
    // shares `root`, so sorting the full paths' bytes gives the same order.
    files.sort_unstable_by(|left, right| {
        left.as_os_str()
            .as_bytes()
            .cmp(right.as_os_str().as_bytes())
    });
    let read_files = AtomicU64::new(0);
    let read_bytes = AtomicU64::new(0);
    let reserved = AtomicU64::new(0);
    // A worker returns `Err` only to stop every worker early.
    let _ = crate::parallel::try_for_each_bounded(files, workers, |path| {
        if stop.load(Ordering::Relaxed) || reserved.load(Ordering::Relaxed) >= budget {
            return Err(());
        }
        let Some((mut file, length)) = open_regular(&path) else {
            return Ok(());
        };
        // Reservations only grow, so once one crosses the budget every later
        // file is skipped. Concurrent workers may leave a little unused.
        let before = reserved.fetch_add(length, Ordering::Relaxed);
        if before.saturating_add(length) > budget {
            return Err(());
        }
        let bytes = read_length(&mut file, length, stop);
        if bytes > 0 {
            read_files.fetch_add(1, Ordering::Relaxed);
            read_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        Ok(())
    });
    PrefetchSummary {
        files: read_files.into_inner(),
        bytes: read_bytes.into_inner(),
    }
}

/// Every regular file under `root`, from a walk that holds one directory
/// handle at a time. A directory that cannot be listed is skipped.
fn regular_files(root: &Path, stop: &AtomicBool) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        if stop.load(Ordering::Relaxed) {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(&directory) else {
            continue;
        };
        let entries = entries
            .filter_map(|entry| {
                let entry = entry.ok()?;
                Some((entry.file_name(), entry.file_type().ok()?))
            })
            .collect::<Vec<_>>();
        for (name, file_type) in entries {
            if file_type.is_dir() {
                pending.push(directory.join(name));
            } else if file_type.is_file() {
                files.push(directory.join(name));
            }
        }
    }
    files
}

/// Open `path` for reading if it is still a regular file, with its length.
/// `O_NONBLOCK` keeps a FIFO swapped in since the listing from blocking.
fn open_regular(path: &Path) -> Option<(File, u64)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    metadata.is_file().then_some((file, metadata.len()))
}

/// Read the first `length` bytes of `file`, stopping early at its end, when
/// `stop` is set, or when a read fails. Returns the bytes read. Most files fit
/// one read, and knowing the length saves the read that would find the end.
fn read_length(file: &mut File, length: u64, stop: &AtomicBool) -> u64 {
    let mut buffer = [0_u8; 64 * 1024];
    let mut total = 0;
    while total < length && !stop.load(Ordering::Relaxed) {
        match file.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(read) => total += read as u64,
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::AtomicBool;

    use tempfile::tempdir;

    use super::{Prefetch, read_tree};
    use crate::PrefetchSummary;

    /// Files of 1 to 5 bytes at three depths, an empty file, a read-only
    /// directory, and links to a file and a directory outside the tree.
    fn fixture(root: &Path) -> PathBuf {
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("large"), vec![7; 4096]).unwrap();
        let tree = root.join("tree");
        let nested = tree.join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        fs::write(tree.join("one"), b"1").unwrap();
        fs::write(tree.join("a").join("two"), b"22").unwrap();
        fs::write(nested.join("three"), b"333").unwrap();
        fs::write(nested.join("four"), b"4444").unwrap();
        fs::write(nested.join("five"), b"55555").unwrap();
        fs::write(tree.join("empty"), b"").unwrap();
        symlink(outside.join("large"), tree.join("file-link")).unwrap();
        symlink(&outside, tree.join("directory-link")).unwrap();
        fs::set_permissions(tree.join("a"), fs::Permissions::from_mode(0o555)).unwrap();
        tree
    }

    fn restore(tree: &Path) {
        fs::set_permissions(tree.join("a"), fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[test]
    fn reads_every_file_once_and_follows_no_link() {
        for workers in [1, 4] {
            let root = tempdir().unwrap();
            let tree = fixture(root.path());
            let summary = read_tree(&tree, workers, u64::MAX, &AtomicBool::new(false));
            assert_eq!(
                summary,
                PrefetchSummary {
                    files: 5,
                    bytes: 15
                }
            );
            assert_eq!(
                fs::read(tree.join("a").join("b").join("five")).unwrap(),
                b"55555"
            );
            restore(&tree);
        }
    }

    #[test]
    fn stops_reading_at_the_budget() {
        let root = tempdir().unwrap();
        let tree = fixture(root.path());
        let summary = read_tree(&tree, 1, 6, &AtomicBool::new(false));
        assert!(summary.bytes <= 6, "{summary:?}");
        assert!(summary.files < 5, "{summary:?}");
        restore(&tree);
    }

    #[test]
    fn reads_nothing_once_stopped() {
        let root = tempdir().unwrap();
        let tree = fixture(root.path());
        let summary = read_tree(&tree, 4, u64::MAX, &AtomicBool::new(true));
        assert_eq!(summary, PrefetchSummary::default());
        restore(&tree);
    }

    #[test]
    fn skips_what_it_cannot_open_and_a_missing_tree() {
        let root = tempdir().unwrap();
        let tree = fixture(root.path());
        fs::set_permissions(tree.join("one"), fs::Permissions::from_mode(0o000)).unwrap();
        let unlisted = tree.join("a").join("b");
        fs::set_permissions(&unlisted, fs::Permissions::from_mode(0o000)).unwrap();
        // Only `a/two` is left to read.
        assert_eq!(
            read_tree(&tree, 4, u64::MAX, &AtomicBool::new(false)),
            PrefetchSummary { files: 1, bytes: 2 }
        );
        fs::set_permissions(&unlisted, fs::Permissions::from_mode(0o755)).unwrap();
        restore(&tree);
        assert_eq!(
            read_tree(
                &root.path().join("missing"),
                4,
                u64::MAX,
                &AtomicBool::new(false)
            ),
            PrefetchSummary::default()
        );
    }

    /// Finishing waits for the background reads, and dropping an unfinished
    /// prefetch stops and joins it rather than leaving a thread behind.
    #[test]
    fn finishing_or_dropping_joins_the_reads() {
        let root = tempdir().unwrap();
        let tree = fixture(root.path());
        let summary = Prefetch::start(&tree, 4, u64::MAX).finish();
        assert!(summary.files <= 5 && summary.bytes <= 15, "{summary:?}");
        drop(Prefetch::start(&tree, 4, u64::MAX));
        drop(Prefetch::start(&root.path().join("missing"), 4, u64::MAX));
        restore(&tree);
    }
}
