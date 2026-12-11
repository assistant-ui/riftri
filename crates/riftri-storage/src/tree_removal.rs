//! Permissions a Unix tree needs before `remove_dir_all` can delete it.
//!
//! Unlinking an entry needs write and search permission on its parent
//! directory and nothing on the entry itself, so a read-only file or symlink
//! never blocks deletion. Listing a directory, which recursive deletion must do
//! first, also needs read permission on it. Only directories are therefore
//! inspected and changed: the entry type comes from `readdir`, so files and
//! symlinks are neither stat'ed nor chmod'ed, and a directory is chmod'ed only
//! when it lacks one of the owner `rwx` bits. Symlinks are never followed.
//!
//! On macOS the prepared tree is then deleted here too, in parallel; see
//! [`remove_tree`].

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
#[cfg(any(test, target_os = "macos"))]
use std::path::PathBuf;

use crate::StorageError;

/// Owner read, write, and search: what listing a directory and unlinking its
/// entries require.
const OWNER_REMOVAL_BITS: u32 = 0o700;

pub(crate) fn make_tree_removable(path: &Path) -> Result<(), StorageError> {
    let metadata = symlink_metadata(path)?;
    if !metadata.file_type().is_dir() {
        // A file or symlink is deleted through its parent's permissions.
        return Ok(());
    }
    make_directory_removable(path, metadata.permissions().mode())
}

fn make_directory_removable(path: &Path, mode: u32) -> Result<(), StorageError> {
    if mode & OWNER_REMOVAL_BITS != OWNER_REMOVAL_BITS {
        set_mode(path, mode | OWNER_REMOVAL_BITS)?;
    }
    // Collect child directory names and close the handle before descending,
    // so a deep tree holds one directory handle at a time.
    let mut directories = Vec::new();
    for entry in fs::read_dir(path).map_err(|source| io("read tree for removal", path, source))? {
        let entry = entry.map_err(|source| io("read tree entry for removal", path, source))?;
        let file_type = entry
            .file_type()
            .map_err(|source| io("inspect tree entry for removal", &entry.path(), source))?;
        if file_type.is_dir() {
            directories.push(entry.file_name());
        }
    }
    let mut child = path.to_path_buf();
    for name in directories {
        child.push(name);
        // Re-read without following links: the entry type above came from
        // `readdir`, and only a real directory's own mode is ever changed.
        let metadata = symlink_metadata(&child)?;
        if metadata.file_type().is_dir() {
            make_directory_removable(&child, metadata.permissions().mode())?;
        }
        child.pop();
    }
    Ok(())
}

/// Directories this many levels below the deleted root are each deleted whole
/// by one worker. Entries above them are deleted on the calling thread.
#[cfg(any(test, target_os = "macos"))]
const SUBTREE_DEPTH: usize = 3;

/// Delete the tree at `path`, which [`make_tree_removable`] has prepared, on
/// up to `workers` threads.
///
/// Like the permission walk, each directory is listed and its handle closed
/// before anything in it is deleted, so every thread holds at most one
/// directory handle however deep the tree is. Entries are typed by `readdir`
/// and deleted by path: a symlink is deleted, never followed. An entry that
/// disappears before its turn is skipped, as `remove_dir_all` skips it.
#[cfg(any(test, target_os = "macos"))]
pub(crate) fn remove_tree(path: &Path, workers: usize) -> Result<(), StorageError> {
    if !symlink_metadata(path)?.file_type().is_dir() {
        return skip_missing(fs::remove_file(path))
            .map_err(|source| io("remove tree entry", path, source));
    }
    let mut subtrees = Vec::new();
    let directories = remove_files(path, SUBTREE_DEPTH, &mut subtrees)?;
    crate::parallel::try_for_each_bounded(subtrees, workers, |subtree| {
        remove_directories(remove_files(&subtree, usize::MAX, &mut Vec::new())?)
    })?;
    remove_directories(directories)
}

/// Delete every entry under `root` except directories, descending fewer than
/// `max_depth` levels. Directories `max_depth` levels down go to `deeper`
/// untouched. Returns the directories visited, each after its parent.
#[cfg(any(test, target_os = "macos"))]
fn remove_files(
    root: &Path,
    max_depth: usize,
    deeper: &mut Vec<PathBuf>,
) -> Result<Vec<PathBuf>, StorageError> {
    let mut visited = Vec::new();
    let mut pending = vec![(root.to_path_buf(), 0)];
    while let Some((directory, depth)) = pending.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(io("read tree for removal", &directory, error)),
        }
        .map(|entry| entry.and_then(|entry| Ok((entry.file_name(), entry.file_type()?))))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|source| io("read tree entry for removal", &directory, source))?;
        for (name, file_type) in entries {
            let child = directory.join(name);
            if !file_type.is_dir() {
                skip_missing(fs::remove_file(&child))
                    .map_err(|source| io("remove tree entry", &child, source))?;
            } else if depth + 1 < max_depth {
                pending.push((child, depth + 1));
            } else {
                deeper.push(child);
            }
        }
        visited.push(directory);
    }
    Ok(visited)
}

#[cfg(any(test, target_os = "macos"))]
fn remove_directories(directories: Vec<PathBuf>) -> Result<(), StorageError> {
    for directory in directories.into_iter().rev() {
        skip_missing(fs::remove_dir(&directory))
            .map_err(|source| io("remove tree directory", &directory, source))?;
    }
    Ok(())
}

#[cfg(any(test, target_os = "macos"))]
fn skip_missing(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn symlink_metadata(path: &Path) -> Result<fs::Metadata, StorageError> {
    #[cfg(test)]
    counters::record(&counters::LSTATS, path);
    fs::symlink_metadata(path).map_err(|source| io("inspect tree for removal", path, source))
}

fn set_mode(path: &Path, mode: u32) -> Result<(), StorageError> {
    #[cfg(test)]
    counters::record(&counters::CHMODS, path);
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
        .map_err(|source| io("prepare directory for removal", path, source))
}

fn io(operation: &'static str, path: &Path, source: std::io::Error) -> StorageError {
    StorageError::Io {
        operation,
        path: path.to_path_buf(),
        source,
    }
}

/// Per-thread records of the paths this module stat'ed and chmod'ed.
#[cfg(test)]
mod counters {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::thread::LocalKey;

    thread_local! {
        pub(super) static LSTATS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
        pub(super) static CHMODS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn record(counter: &'static LocalKey<RefCell<Vec<PathBuf>>>, path: &Path) {
        counter.with(|paths| paths.borrow_mut().push(path.to_path_buf()));
    }

    pub(super) fn take(counter: &'static LocalKey<RefCell<Vec<PathBuf>>>) -> Vec<PathBuf> {
        counter.with(|paths| std::mem::take(&mut *paths.borrow_mut()))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::{Path, PathBuf};

    use tempfile::tempdir;

    use super::{SUBTREE_DEPTH, counters, make_tree_removable, remove_directories, remove_tree};
    use crate::StorageError;

    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn set_mode(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn sorted(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
        paths.sort();
        paths
    }

    #[test]
    fn read_only_tree_is_deleted_without_touching_files_or_link_targets() {
        let root = tempdir().unwrap();
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        let outside_file = outside.join("target");
        fs::write(&outside_file, b"keep").unwrap();
        set_mode(&outside_file, 0o444);
        set_mode(&outside, 0o555);

        let tree = root.path().join("tree");
        let nested = tree.join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        let writable = tree.join("writable");
        fs::create_dir(&writable).unwrap();
        fs::write(tree.join("top"), b"top").unwrap();
        fs::write(nested.join("leaf"), b"leaf").unwrap();
        fs::write(writable.join("plain"), b"plain").unwrap();
        symlink("leaf", nested.join("inside-link")).unwrap();
        symlink(&outside, tree.join("a").join("outside-dir-link")).unwrap();
        symlink(&outside_file, writable.join("outside-file-link")).unwrap();
        set_mode(&tree.join("top"), 0o444);
        set_mode(&nested.join("leaf"), 0o444);
        set_mode(&nested, 0o555);
        set_mode(&tree.join("a"), 0o555);
        set_mode(&tree, 0o555);
        let outside_modes = (mode(&outside), mode(&outside_file));
        let writable_mode = mode(&writable);

        counters::take(&counters::LSTATS);
        counters::take(&counters::CHMODS);
        make_tree_removable(&tree).unwrap();
        let chmods = sorted(counters::take(&counters::CHMODS));
        let lstats = sorted(counters::take(&counters::LSTATS));

        // Only the three directories missing owner bits were changed; the
        // already-writable directory, every file, and every link were not.
        assert_eq!(
            chmods,
            sorted(vec![tree.clone(), tree.join("a"), nested.clone()])
        );
        // Files and symlinks are typed by `readdir` and never stat'ed.
        assert_eq!(
            lstats,
            sorted(vec![
                tree.clone(),
                tree.join("a"),
                nested.clone(),
                writable.clone()
            ])
        );
        assert_eq!(mode(&tree.join("top")), 0o444);
        assert_eq!(mode(&nested.join("leaf")), 0o444);
        assert_eq!(mode(&writable), writable_mode);

        fs::remove_dir_all(&tree).unwrap();
        assert!(!tree.exists());
        assert_eq!((mode(&outside), mode(&outside_file)), outside_modes);
        assert_eq!(fs::read(&outside_file).unwrap(), b"keep");
        set_mode(&outside, 0o755);
    }

    #[test]
    fn writable_tree_needs_no_permission_changes() {
        let root = tempdir().unwrap();
        let tree = root.path().join("tree");
        for directory in ["one/two", "three"] {
            fs::create_dir_all(tree.join(directory)).unwrap();
        }
        for (index, file) in ["one/a", "one/two/b", "three/c", "d"].iter().enumerate() {
            fs::write(tree.join(file), index.to_string()).unwrap();
            set_mode(&tree.join(file), 0o444);
        }
        counters::take(&counters::LSTATS);
        counters::take(&counters::CHMODS);
        make_tree_removable(&tree).unwrap();
        assert!(counters::take(&counters::CHMODS).is_empty());
        assert_eq!(counters::take(&counters::LSTATS).len(), 4);
        fs::remove_dir_all(&tree).unwrap();
    }

    #[test]
    fn missing_owner_read_or_search_is_restored() {
        let root = tempdir().unwrap();
        let tree = root.path().join("tree");
        let unreadable = tree.join("unreadable");
        let unsearchable = tree.join("unsearchable");
        fs::create_dir_all(&unreadable).unwrap();
        fs::create_dir_all(&unsearchable).unwrap();
        fs::write(unreadable.join("file"), b"x").unwrap();
        fs::write(unsearchable.join("file"), b"y").unwrap();
        set_mode(&unreadable, 0o300);
        set_mode(&unsearchable, 0o600);
        make_tree_removable(&tree).unwrap();
        assert_eq!(mode(&unreadable) & 0o700, 0o700);
        assert_eq!(mode(&unsearchable) & 0o700, 0o700);
        fs::remove_dir_all(&tree).unwrap();
    }

    #[test]
    fn a_link_or_file_root_is_left_alone() {
        let root = tempdir().unwrap();
        let target = root.path().join("target");
        fs::create_dir(&target).unwrap();
        set_mode(&target, 0o555);
        let link = root.path().join("link");
        symlink(&target, &link).unwrap();
        let file = root.path().join("file");
        fs::write(&file, b"x").unwrap();
        set_mode(&file, 0o444);
        counters::take(&counters::CHMODS);
        make_tree_removable(&link).unwrap();
        make_tree_removable(&file).unwrap();
        assert!(counters::take(&counters::CHMODS).is_empty());
        assert_eq!(mode(&target), 0o555);
        assert_eq!(mode(&file), 0o444);
        set_mode(&target, 0o755);
    }

    /// Files, links, and empty directories at every level above, at, and
    /// below the depth where subtrees go to workers, with enough subtrees to
    /// keep several workers busy. Every link points at `outside`.
    fn mixed_tree(root: &Path, outside: &Path) -> PathBuf {
        let tree = root.join("tree");
        let mut chain = tree.clone();
        for level in 0..=SUBTREE_DEPTH + 2 {
            fs::create_dir_all(&chain).unwrap();
            fs::write(chain.join(format!("file-{level}")), b"x").unwrap();
            set_mode(&chain.join(format!("file-{level}")), 0o444);
            symlink(outside, chain.join(format!("directory-link-{level}"))).unwrap();
            symlink(
                outside.join("target"),
                chain.join(format!("file-link-{level}")),
            )
            .unwrap();
            fs::create_dir(chain.join(format!("empty-{level}"))).unwrap();
            chain.push(format!("level-{}", level + 1));
        }
        for index in 0..12 {
            let nested = tree
                .join("a")
                .join("b")
                .join(format!("wide-{index}"))
                .join("nested");
            fs::create_dir_all(&nested).unwrap();
            fs::write(nested.join("file"), b"y").unwrap();
        }
        tree
    }

    fn outside(root: &Path) -> PathBuf {
        let outside = root.join("outside");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("target"), b"keep").unwrap();
        outside
    }

    fn assert_missing(path: &Path) {
        assert_eq!(
            fs::symlink_metadata(path).unwrap_err().kind(),
            std::io::ErrorKind::NotFound,
            "{} still exists",
            path.display()
        );
    }

    #[test]
    fn remove_tree_deletes_every_level_but_no_link_target() {
        for workers in [1, 4] {
            let root = tempdir().unwrap();
            let outside = outside(root.path());
            let tree = mixed_tree(root.path(), &outside);
            set_mode(&tree.join("level-1").join("level-2"), 0o555);
            set_mode(&tree.join("level-1"), 0o555);
            make_tree_removable(&tree).unwrap();
            remove_tree(&tree, workers).unwrap();
            assert_missing(&tree);
            assert_eq!(fs::read(outside.join("target")).unwrap(), b"keep");
            assert_eq!(fs::read_dir(&outside).unwrap().count(), 1);
        }
    }

    /// A delete that stops partway names the entry and leaves the rest for a
    /// retry, which finishes once the tree is prepared.
    #[test]
    fn remove_tree_reports_an_entry_it_cannot_delete_and_a_retry_finishes() {
        let root = tempdir().unwrap();
        let outside = outside(root.path());
        let tree = mixed_tree(root.path(), &outside);
        let locked = tree.join("a").join("b").join("wide-3").join("nested");
        set_mode(&locked, 0o555);
        match remove_tree(&tree, 4).unwrap_err() {
            StorageError::Io {
                operation,
                path,
                source,
            } => {
                assert_eq!(operation, "remove tree entry");
                assert_eq!(path, locked.join("file"));
                assert_eq!(source.kind(), std::io::ErrorKind::PermissionDenied);
            }
            other => panic!("unexpected error: {other}"),
        }
        assert_eq!(fs::read(locked.join("file")).unwrap(), b"y");
        make_tree_removable(&tree).unwrap();
        remove_tree(&tree, 4).unwrap();
        assert_missing(&tree);
        assert_eq!(fs::read(outside.join("target")).unwrap(), b"keep");
    }

    #[test]
    fn remove_tree_deletes_a_link_root_without_following_it() {
        let root = tempdir().unwrap();
        let outside = outside(root.path());
        let link = root.path().join("link");
        symlink(&outside, &link).unwrap();
        remove_tree(&link, 4).unwrap();
        assert_missing(&link);
        assert_eq!(fs::read(outside.join("target")).unwrap(), b"keep");
    }

    /// A directory that disappears before its turn counts as deleted, as
    /// `remove_dir_all` counts it.
    #[test]
    fn a_directory_already_gone_is_skipped() {
        let root = tempdir().unwrap();
        let parent = root.path().join("parent");
        fs::create_dir(&parent).unwrap();
        remove_directories(vec![parent.clone(), parent.join("gone")]).unwrap();
        assert_missing(&parent);
    }
}
