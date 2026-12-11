//! Destination-specific storage capability probing and native COW operations.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

#[cfg(any(test, target_os = "windows"))]
mod exact_copy;
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
mod parallel;
#[cfg(target_os = "macos")]
mod prefetch;
mod private_size;
#[cfg(unix)]
mod tree_removal;

pub use private_size::private_data_bytes;

/// What a [`TreePrefetch`] read before it was finished.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PrefetchSummary {
    /// Regular files read.
    pub files: u64,
    /// Bytes read across those files.
    pub bytes: u64,
}

/// Reads every regular file under a tree on background threads, in Git's
/// index order, while the caller runs Git commands that read the same files,
/// such as the index refresh in a new view. Nothing in the tree changes, and
/// anything that cannot be listed or opened is skipped.
///
/// On macOS, an APFS clone starts with none of its base's file data cached, so
/// this reads on as many threads as file clones use, up to 1 GiB in total.
/// Elsewhere it reads nothing. Finishing or dropping it stops the reads and
/// waits for its threads.
pub struct TreePrefetch {
    #[cfg(target_os = "macos")]
    inner: prefetch::Prefetch,
}

impl TreePrefetch {
    #[cfg(target_os = "macos")]
    pub fn start(path: &Path) -> Self {
        Self {
            inner: prefetch::Prefetch::start(
                path,
                parallel::file_clone_parallelism(),
                prefetch::BUDGET_BYTES,
            ),
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn start(_path: &Path) -> Self {
        Self {}
    }

    /// Stop reading and wait for the background threads.
    #[cfg(target_os = "macos")]
    pub fn finish(self) -> PrefetchSummary {
        self.inner.finish()
    }

    #[cfg(not(target_os = "macos"))]
    pub fn finish(self) -> PrefetchSummary {
        PrefetchSummary::default()
    }
}

/// Grant what deleting the directory tree at `path` needs, without deleting
/// anything. Symlinks are never followed or changed.
///
/// On Unix, unlinking an entry needs write and search permission on its
/// parent directory, never on the entry, so only directories missing an owner
/// `rwx` bit are changed and files are not inspected at all. On Windows the
/// read-only attribute blocks deletion itself, so every directory and file
/// becomes writable, as [`RefsBlockCloner::make_tree_owner_writable`] does.
#[cfg(unix)]
pub fn make_tree_removable(path: &Path) -> Result<(), StorageError> {
    tree_removal::make_tree_removable(path)
}

#[cfg(target_os = "windows")]
pub fn make_tree_removable(path: &Path) -> Result<(), StorageError> {
    refs::make_tree_owner_writable(path)
}

#[cfg(not(any(unix, target_os = "windows")))]
pub fn make_tree_removable(_path: &Path) -> Result<(), StorageError> {
    Err(StorageError::UnsupportedPlatform {
        backend: "tree removal",
    })
}

/// Errors from concrete native storage operations.
#[derive(Debug, Error)]
pub enum StorageError {
    #[error("{backend} is unavailable on this platform")]
    UnsupportedPlatform { backend: &'static str },

    #[error("clone source is not a directory: {0}")]
    InvalidSource(PathBuf),

    #[error("clone destination already exists: {0}")]
    DestinationExists(PathBuf),

    #[error("unsupported filesystem entry in immutable base: {0}")]
    UnsupportedEntry(PathBuf),

    #[error("{operation} {path}: {source}")]
    Io {
        operation: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("clone {source_path} to {destination}: {source}")]
    Clone {
        source_path: PathBuf,
        destination: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[error("invalid OverlayFS layout at {path}: {detail}")]
    InvalidOverlayFsLayout { path: PathBuf, detail: String },

    #[error("refusing to change OverlayFS mount at {path}: {detail}")]
    OverlayFsMountConflict { path: PathBuf, detail: String },

    #[error("OverlayFS mount helper could not {operation} at {path}: {detail}")]
    OverlayFsHelper {
        operation: &'static str,
        path: PathBuf,
        detail: String,
    },
}

/// Write-permission bits (a subset of `0o222`) that a normal checkout would
/// grant under the current process umask.
///
/// COW backends make the base tree read-only before cloning, so files inherit
/// `0o444`. Restoring only the owner bit (`0o200`) would drop the group/other
/// write bits that a plain `git worktree add` keeps under `umask 002` or
/// `core.sharedRepository=group`. ORing these bits back in makes a COW
/// worktree match what a normal checkout under the same umask produces.
#[cfg(unix)]
pub(crate) fn umask_writable_bits() -> std::io::Result<u32> {
    current_umask().map(writable_bits_for_umask)
}

/// Pure computation of the write bits granted under `umask`, split out so the
/// masking logic is unit-testable without mutating the real process umask.
#[cfg(unix)]
fn writable_bits_for_umask(umask: u32) -> u32 {
    0o222 & !umask
}

/// Read without ever changing the parent's process-wide mask. Capture this
/// once per operation, not per file: workers must not race a read/restore pair.
#[cfg(unix)]
fn current_umask() -> std::io::Result<u32> {
    #[cfg(target_os = "linux")]
    if let Ok(status) = std::fs::read_to_string("/proc/thread-self/status")
        && let Some(value) = status.lines().find_map(|line| line.strip_prefix("Umask:"))
    {
        return parse_umask(value.as_bytes());
    }
    #[cfg(target_os = "macos")]
    if let Some(mask) = CAPTURED_UMASK.get() {
        return Ok(*mask);
    }
    // Also supports Linux environments without a readable procfs Umask field,
    // and macOS processes that did not capture their mask at startup.
    inherited_umask()
}

/// The mask [`capture_process_umask`] read while the process had one thread.
#[cfg(target_os = "macos")]
static CAPTURED_UMASK: std::sync::OnceLock<u32> = std::sync::OnceLock::new();

/// Capture the process umask once, so later reads need not spawn a shell.
///
/// macOS has no side-effect-free way to read the mask: `umask(2)` only reads
/// by setting. A file another thread created between setting and restoring
/// would get the temporary mask, so the mask is read only while the kernel
/// reports that this process has exactly one thread: no other thread then
/// exists to create a file in between. The temporary mask is also `0o777`,
/// which could only ever withhold permissions, never grant them.
///
/// Call this as the first statement of `main` in a binary that never changes
/// its own mask afterwards. Later reads return the captured value, which is
/// then the process's mask for its whole life.
///
/// Returns the captured mask, or `None` when nothing was captured: another
/// thread exists, the thread count is unavailable, or the platform reads the
/// mask without changing it (Linux procfs) or has none (Windows). Readers then
/// keep asking a child shell exactly as before. A later call returns the first
/// capture.
pub fn capture_process_umask() -> Option<u32> {
    #[cfg(target_os = "macos")]
    {
        if let Some(mask) = CAPTURED_UMASK.get() {
            return Some(*mask);
        }
        if process_thread_count() != Some(1) {
            return None;
        }
        // SAFETY: `umask` has no memory-safety preconditions and cannot fail.
        // The kernel just reported this thread as the process's only one, so
        // no file can be created under the temporary mask before the second
        // call restores the original.
        let mask = unsafe {
            let original = libc::umask(0o777);
            libc::umask(original);
            original
        };
        Some(*CAPTURED_UMASK.get_or_init(|| u32::from(mask) & 0o777))
    }
    #[cfg(not(target_os = "macos"))]
    {
        None
    }
}

/// The number of threads the kernel reports for this process.
#[cfg(target_os = "macos")]
fn process_thread_count() -> Option<i32> {
    let mut info = std::mem::MaybeUninit::<libc::proc_taskinfo>::zeroed();
    let size = libc::c_int::try_from(std::mem::size_of::<libc::proc_taskinfo>()).ok()?;
    // SAFETY: `info` is a writable, properly aligned `proc_taskinfo`, and the
    // kernel writes at most `size` bytes into it.
    let written = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDTASKINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        return None;
    }
    // SAFETY: the kernel filled the whole structure, and every field is a
    // plain integer valid for any bit pattern.
    Some(unsafe { info.assume_init() }.pti_threadnum)
}

#[cfg(unix)]
fn inherited_umask() -> std::io::Result<u32> {
    // POSIX children inherit the mask. Only the child shell queries it;
    // an empty environment prevents startup hooks from changing the value.
    let output = std::process::Command::new("/bin/sh")
        .args(["-c", "umask"])
        .env_clear()
        .stdin(std::process::Stdio::null())
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(
            "could not query inherited process umask",
        ));
    }
    parse_umask(&output.stdout)
}

#[cfg(unix)]
fn parse_umask(bytes: &[u8]) -> std::io::Result<u32> {
    let invalid = || std::io::Error::other("invalid process umask");
    let text = std::str::from_utf8(bytes).map_err(|_| invalid())?.trim();
    if text.is_empty() || !text.bytes().all(|byte| (b'0'..=b'7').contains(&byte)) {
        return Err(invalid());
    }
    let mask = u32::from_str_radix(text, 8).map_err(|_| invalid())?;
    if mask > 0o777 {
        return Err(invalid());
    }
    Ok(mask)
}

/// Native APFS clone operations used by the explicit macOS prototype.
pub struct ApfsCloner;

impl ApfsCloner {
    /// Clone an immutable base and restore owner permissions in one traversal.
    #[cfg(target_os = "macos")]
    pub fn clone_tree_owner_writable(
        source: &Path,
        destination: &Path,
    ) -> Result<(), StorageError> {
        apfs::clone_tree_owner_writable(source, destination)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn clone_tree_owner_writable(
        source: &Path,
        destination: &Path,
    ) -> Result<(), StorageError> {
        Self::clone_tree(source, destination)?;
        Self::make_tree_owner_writable(destination)
    }

    /// Clone a directory tree without permitting a byte-copy fallback.
    #[cfg(target_os = "macos")]
    pub fn clone_tree(source: &Path, destination: &Path) -> Result<(), StorageError> {
        apfs::clone_tree(source, destination)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn clone_tree(_source: &Path, _destination: &Path) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "APFS cloning",
        })
    }

    /// Remove write permission from an immutable base tree.
    #[cfg(target_os = "macos")]
    pub fn make_tree_read_only(path: &Path) -> Result<(), StorageError> {
        apfs::make_tree_read_only(path)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn make_tree_read_only(_path: &Path) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "APFS cloning",
        })
    }

    /// Restore owner write/search permission after cloning a read-only base.
    #[cfg(target_os = "macos")]
    pub fn make_tree_owner_writable(path: &Path) -> Result<(), StorageError> {
        apfs::make_tree_owner_writable(path)
    }

    #[cfg(not(target_os = "macos"))]
    pub fn make_tree_owner_writable(_path: &Path) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "APFS cloning",
        })
    }
}

#[cfg(target_os = "macos")]
mod apfs;

#[cfg(target_os = "macos")]
mod macos_acl;

#[cfg(target_os = "macos")]
pub mod checkout_clone;

/// Inspect the entry's extended macOS ACL without following symlinks.
/// Errors are returned rather than interpreting unreadable ACLs as absent.
#[cfg(target_os = "macos")]
pub fn has_macos_acl(path: &Path) -> Result<bool, StorageError> {
    macos_acl::has_extended_acl(path)
}

/// Linux `FICLONE` operations used by the native reflink backend.
pub struct ReflinkCloner;

impl ReflinkCloner {
    /// Clone an immutable base and restore owner permissions in one traversal.
    #[cfg(target_os = "linux")]
    pub fn clone_tree_owner_writable(
        source: &Path,
        destination: &Path,
    ) -> Result<(), StorageError> {
        reflink::clone_tree_owner_writable(source, destination)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn clone_tree_owner_writable(
        source: &Path,
        destination: &Path,
    ) -> Result<(), StorageError> {
        Self::clone_tree(source, destination)?;
        Self::make_tree_owner_writable(destination)
    }

    /// Actively verify reflink support using two unnamed files on the target
    /// volume. No probe artifact remains after this call or a process exit.
    #[cfg(target_os = "linux")]
    pub fn probe(destination: &Path) -> BackendCapability {
        let volume = match inspect_destination(destination) {
            Ok(volume) => volume,
            Err(error) => return unavailable(BackendKind::Reflink, &error),
        };
        if volume.read_only {
            return BackendCapability {
                kind: BackendKind::Reflink,
                status: CapabilityStatus::Unsupported,
                volume: Some(volume),
                explanation: "reflinks require a writable destination volume".to_owned(),
                requires_explicit_fallback: false,
            };
        }
        if !matches!(volume.identity.filesystem.as_str(), "btrfs" | "xfs") {
            let filesystem = volume.identity.filesystem.clone();
            return BackendCapability {
                kind: BackendKind::Reflink,
                status: CapabilityStatus::Unsupported,
                volume: Some(volume),
                explanation: format!(
                    "the Linux reflink backend currently supports Btrfs and reflink-enabled XFS, not {filesystem}"
                ),
                requires_explicit_fallback: false,
            };
        }

        match reflink::probe(&volume.probe_path) {
            Ok(()) => BackendCapability {
                kind: BackendKind::Reflink,
                status: CapabilityStatus::Supported,
                explanation: format!(
                    "active FICLONE probe succeeded on {}",
                    volume.identity.filesystem
                ),
                volume: Some(volume),
                requires_explicit_fallback: false,
            },
            Err(error) => {
                let status = match error.raw_os_error() {
                    Some(libc::EOPNOTSUPP | libc::ENOTTY | libc::EINVAL | libc::EXDEV) => {
                        CapabilityStatus::Unsupported
                    }
                    _ => CapabilityStatus::Unavailable,
                };
                BackendCapability {
                    kind: BackendKind::Reflink,
                    status,
                    explanation: format!(
                        "active FICLONE probe failed on {}: {error}",
                        volume.identity.filesystem
                    ),
                    volume: Some(volume),
                    requires_explicit_fallback: false,
                }
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn probe(destination: &Path) -> BackendCapability {
        BackendCapability {
            kind: BackendKind::Reflink,
            status: CapabilityStatus::Unsupported,
            volume: None,
            explanation: format!(
                "Linux FICLONE probing is unavailable for {}",
                destination.display()
            ),
            requires_explicit_fallback: false,
        }
    }

    /// Clone a directory tree without permitting a byte-copy fallback.
    #[cfg(target_os = "linux")]
    pub fn clone_tree(source: &Path, destination: &Path) -> Result<(), StorageError> {
        reflink::clone_tree(source, destination)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn clone_tree(_source: &Path, _destination: &Path) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux reflinking",
        })
    }

    #[cfg(target_os = "linux")]
    pub fn make_tree_read_only(path: &Path) -> Result<(), StorageError> {
        reflink::make_tree_read_only(path)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn make_tree_read_only(_path: &Path) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux reflinking",
        })
    }

    #[cfg(target_os = "linux")]
    pub fn make_tree_owner_writable(path: &Path) -> Result<(), StorageError> {
        reflink::make_tree_owner_writable(path)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn make_tree_owner_writable(_path: &Path) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux reflinking",
        })
    }
}

#[cfg(target_os = "linux")]
mod reflink;

/// Linux kernel OverlayFS mount operations.
pub struct OverlayFsMounter;

/// Durable paths owned by one OverlayFS-backed worktree operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OverlayFsLayout {
    root: PathBuf,
    lower: PathBuf,
    upper: PathBuf,
    work: PathBuf,
    merged: PathBuf,
}

/// Extended-attribute policy used by one OverlayFS mount.
///
/// Rootless mounts need `user.overlay.*` metadata inside their private user
/// namespace. The installed root helper instead uses privileged
/// `trusted.overlay.*` metadata so an ordinary user cannot forge metacopy or
/// redirect attributes in a helper-mounted view.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OverlayFsMountProfile {
    #[default]
    RootlessUserXattr,
    PrivilegedTrustedXattr,
}

impl OverlayFsLayout {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn lower(&self) -> &Path {
        &self.lower
    }

    pub fn upper(&self) -> &Path {
        &self.upper
    }

    pub fn work(&self) -> &Path {
        &self.work
    }

    pub fn merged(&self) -> &Path {
        &self.merged
    }
}

/// Kernel identity required to recover or unmount one exact OverlayFS mount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayFsMountIdentity {
    #[serde(default)]
    pub profile: OverlayFsMountProfile,
    pub boot_id: String,
    pub mount_namespace_device: u64,
    pub mount_namespace_inode: u64,
    pub mount_id: u64,
}

/// Boot and mount-namespace identity persisted before an OverlayFS mount.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OverlayFsMountContext {
    #[serde(default)]
    pub profile: OverlayFsMountProfile,
    pub boot_id: String,
    pub mount_namespace_device: u64,
    pub mount_namespace_inode: u64,
}

impl OverlayFsMountIdentity {
    pub fn context(&self) -> OverlayFsMountContext {
        OverlayFsMountContext {
            profile: self.profile,
            boot_id: self.boot_id.clone(),
            mount_namespace_device: self.mount_namespace_device,
            mount_namespace_inode: self.mount_namespace_inode,
        }
    }
}

/// Relationship between the current process and a journaled OverlayFS mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OverlayFsMountState {
    Active,
    Absent,
    DifferentNamespace,
    Foreign,
}

/// Recoverable state between durable mount intent and mount-ID persistence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OverlayFsRecoveryState {
    Absent,
    Prepared,
    Mounted(OverlayFsMountIdentity),
    DifferentNamespace,
    Foreign,
}

impl OverlayFsMounter {
    /// Environment override for the root-owned OverlayFS helper executable.
    pub const HELPER_ENV: &'static str = "RIFTRI_OVERLAYFS_HELPER";

    /// Default location used by the explicit helper installer.
    #[cfg(target_os = "linux")]
    pub const DEFAULT_HELPER_PATH: &'static str = "/usr/local/libexec/riftri-overlayfs-helper";

    /// Actively verify mount permission, upper/work compatibility, copy-up,
    /// and private-write isolation against the destination volume.
    #[cfg(target_os = "linux")]
    pub fn probe(destination: &Path) -> BackendCapability {
        let volume = match inspect_destination(destination) {
            Ok(volume) => volume,
            Err(error) => return unavailable(BackendKind::OverlayFs, &error),
        };
        if volume.read_only {
            return BackendCapability {
                kind: BackendKind::OverlayFs,
                status: CapabilityStatus::Unsupported,
                volume: Some(volume),
                explanation: "OverlayFS needs writable upper and work directories".to_owned(),
                requires_explicit_fallback: false,
            };
        }

        match overlayfs::probe(&volume.probe_path) {
            Ok(()) => BackendCapability {
                kind: BackendKind::OverlayFs,
                status: CapabilityStatus::Supported,
                explanation: format!(
                    "active OverlayFS mount and private copy-up probe succeeded on {}",
                    volume.identity.filesystem
                ),
                volume: Some(volume),
                requires_explicit_fallback: false,
            },
            Err(error) => {
                let status = match error.raw_os_error() {
                    Some(libc::ENODEV | libc::EOPNOTSUPP | libc::EINVAL | libc::EXDEV) => {
                        CapabilityStatus::Unsupported
                    }
                    _ => CapabilityStatus::Unavailable,
                };
                BackendCapability {
                    kind: BackendKind::OverlayFs,
                    status,
                    explanation: format!(
                        "active OverlayFS probe failed on {} while trying to {}: {}",
                        volume.identity.filesystem, error.operation, error.source
                    ),
                    volume: Some(volume),
                    requires_explicit_fallback: false,
                }
            }
        }
    }

    /// Verify that a persistent mount can be created in the caller's current
    /// mount namespace, rather than only in an isolated probe child.
    #[cfg(target_os = "linux")]
    pub fn probe_current_namespace(destination: &Path) -> BackendCapability {
        Self::probe_activation(destination).0
    }

    /// Probe the persistent activation path and return the exact metadata
    /// policy that a durable journal must reuse for every later remount.
    #[cfg(target_os = "linux")]
    pub fn probe_activation(
        destination: &Path,
    ) -> (BackendCapability, Option<OverlayFsMountProfile>) {
        let volume = match inspect_destination(destination) {
            Ok(volume) => volume,
            Err(error) => return (unavailable(BackendKind::OverlayFs, &error), None),
        };
        if volume.read_only {
            return (
                BackendCapability {
                    kind: BackendKind::OverlayFs,
                    status: CapabilityStatus::Unsupported,
                    volume: Some(volume),
                    explanation: "OverlayFS needs writable upper and work directories".to_owned(),
                    requires_explicit_fallback: false,
                },
                None,
            );
        }

        match overlayfs::probe_current_namespace(&volume.probe_path) {
            Ok(()) => (
                BackendCapability {
                    kind: BackendKind::OverlayFs,
                    status: CapabilityStatus::Supported,
                    explanation: format!(
                        "caller-visible OverlayFS mount and private copy-up probe succeeded on {}",
                        volume.identity.filesystem
                    ),
                    volume: Some(volume),
                    requires_explicit_fallback: false,
                },
                Some(OverlayFsMountProfile::RootlessUserXattr),
            ),
            Err(error) if overlayfs::probe_permission_denied(&error) => {
                match overlayfs_helper::probe(&volume.probe_path) {
                    Ok(Some(())) => (
                        BackendCapability {
                            kind: BackendKind::OverlayFs,
                            status: CapabilityStatus::Supported,
                            explanation: format!(
                                "root-owned Riftri helper proved a caller-visible OverlayFS mount and private copy-up on {}",
                                volume.identity.filesystem
                            ),
                            volume: Some(volume),
                            requires_explicit_fallback: false,
                        },
                        Some(OverlayFsMountProfile::PrivilegedTrustedXattr),
                    ),
                    Ok(None) => (
                        BackendCapability {
                            kind: BackendKind::OverlayFs,
                            status: CapabilityStatus::Unavailable,
                            explanation: format!(
                                "caller-visible OverlayFS probe needs mount permission on {}; install the explicit Riftri mount helper or use a mount-capable namespace: {}",
                                volume.identity.filesystem, error
                            ),
                            volume: Some(volume),
                            requires_explicit_fallback: false,
                        },
                        None,
                    ),
                    Err(detail) => (
                        BackendCapability {
                            kind: BackendKind::OverlayFs,
                            status: CapabilityStatus::Unavailable,
                            explanation: format!(
                                "caller-visible OverlayFS probe needs mount permission on {}, and the configured helper was rejected: {detail}",
                                volume.identity.filesystem
                            ),
                            volume: Some(volume),
                            requires_explicit_fallback: false,
                        },
                        None,
                    ),
                }
            }
            Err(error) => {
                let status = match error.raw_os_error() {
                    Some(libc::ENODEV | libc::EOPNOTSUPP | libc::EINVAL | libc::EXDEV) => {
                        CapabilityStatus::Unsupported
                    }
                    _ => CapabilityStatus::Unavailable,
                };
                (
                    BackendCapability {
                        kind: BackendKind::OverlayFs,
                        status,
                        explanation: format!(
                            "caller-visible OverlayFS probe failed on {} while trying to {}: {}",
                            volume.identity.filesystem, error.operation, error.source
                        ),
                        volume: Some(volume),
                        requires_explicit_fallback: false,
                    },
                    None,
                )
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn probe_current_namespace(destination: &Path) -> BackendCapability {
        BackendCapability {
            kind: BackendKind::OverlayFs,
            status: CapabilityStatus::Unsupported,
            volume: None,
            explanation: format!(
                "Linux OverlayFS probing is unavailable for {}",
                destination.display()
            ),
            requires_explicit_fallback: false,
        }
    }

    /// Capture the boot and mount namespace before any persistent mount.
    #[cfg(target_os = "linux")]
    pub fn current_mount_context() -> Result<OverlayFsMountContext, StorageError> {
        Self::current_mount_context_for(OverlayFsMountProfile::RootlessUserXattr)
    }

    /// Capture durable context together with the selected metadata policy.
    #[cfg(target_os = "linux")]
    pub fn current_mount_context_for(
        profile: OverlayFsMountProfile,
    ) -> Result<OverlayFsMountContext, StorageError> {
        overlayfs::current_mount_context(profile)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn current_mount_context() -> Result<OverlayFsMountContext, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    #[cfg(not(target_os = "linux"))]
    pub fn probe(destination: &Path) -> BackendCapability {
        BackendCapability {
            kind: BackendKind::OverlayFs,
            status: CapabilityStatus::Unsupported,
            volume: None,
            explanation: format!(
                "Linux OverlayFS probing is unavailable for {}",
                destination.display()
            ),
            requires_explicit_fallback: false,
        }
    }

    /// Create the private upper/work layout for a future durable mount.
    #[cfg(target_os = "linux")]
    pub fn prepare(
        layout_root: &Path,
        lower: &Path,
        merged: &Path,
    ) -> Result<OverlayFsLayout, StorageError> {
        overlayfs::prepare(layout_root, lower, merged)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn prepare(
        _layout_root: &Path,
        _lower: &Path,
        _merged: &Path,
    ) -> Result<OverlayFsLayout, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Validate and reopen a previously prepared private layout.
    #[cfg(target_os = "linux")]
    pub fn load(
        layout_root: &Path,
        lower: &Path,
        merged: &Path,
    ) -> Result<OverlayFsLayout, StorageError> {
        overlayfs::load(layout_root, lower, merged)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn load(
        _layout_root: &Path,
        _lower: &Path,
        _merged: &Path,
    ) -> Result<OverlayFsLayout, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Reopen a layout for recovery without touching existing state; only a
    /// missing disposable work directory (which no live mount can lack) is
    /// recreated empty.
    #[cfg(target_os = "linux")]
    pub fn load_for_recovery(
        layout_root: &Path,
        lower: &Path,
        merged: &Path,
    ) -> Result<OverlayFsLayout, StorageError> {
        overlayfs::load_for_recovery(layout_root, lower, merged)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn load_for_recovery(
        _layout_root: &Path,
        _lower: &Path,
        _merged: &Path,
    ) -> Result<OverlayFsLayout, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Reload a durable layout and reset only its disposable work directory
    /// when the journaled mount context proves no mount can occupy the merged
    /// destination — neither here nor in another namespace of the same boot.
    #[cfg(target_os = "linux")]
    pub fn load_for_remount(
        layout_root: &Path,
        lower: &Path,
        merged: &Path,
        context: &OverlayFsMountContext,
    ) -> Result<OverlayFsLayout, StorageError> {
        match overlayfs::load_for_remount(layout_root, lower, merged, context) {
            Ok(layout) => Ok(layout),
            Err(error) if overlayfs::storage_permission_denied(&error) => {
                match overlayfs_helper::reset_work(layout_root, lower, merged, context) {
                    Ok(Some(())) => {
                        overlayfs::load_for_remount(layout_root, lower, merged, context)
                    }
                    Ok(None) => Err(error),
                    Err(detail) => Err(StorageError::OverlayFsHelper {
                        operation: "reset a disposable work directory for remount",
                        path: layout_root.to_path_buf(),
                        detail,
                    }),
                }
            }
            Err(error) => Err(error),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn load_for_remount(
        _layout_root: &Path,
        _lower: &Path,
        _merged: &Path,
        _context: &OverlayFsMountContext,
    ) -> Result<OverlayFsLayout, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Mount a prepared view in the caller's current mount namespace.
    #[cfg(target_os = "linux")]
    pub fn mount(layout: &OverlayFsLayout) -> Result<OverlayFsMountIdentity, StorageError> {
        Self::mount_with_profile(layout, OverlayFsMountProfile::RootlessUserXattr)
    }

    /// Mount with the same metadata policy persisted by the add journal.
    #[cfg(target_os = "linux")]
    pub fn mount_with_profile(
        layout: &OverlayFsLayout,
        profile: OverlayFsMountProfile,
    ) -> Result<OverlayFsMountIdentity, StorageError> {
        match profile {
            OverlayFsMountProfile::RootlessUserXattr => {
                overlayfs::mount_with_profile(layout, profile)
            }
            OverlayFsMountProfile::PrivilegedTrustedXattr => {
                match overlayfs_helper::mount(layout) {
                    Ok(Some(identity)) => Ok(identity),
                    Ok(None) => Err(StorageError::OverlayFsHelper {
                        operation: "mount a validated view",
                        path: layout.merged.clone(),
                        detail:
                            "the journal requires the installed helper, but no helper is configured"
                                .to_owned(),
                    }),
                    Err(detail) => Err(StorageError::OverlayFsHelper {
                        operation: "mount a validated view",
                        path: layout.merged.clone(),
                        detail,
                    }),
                }
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn mount(_layout: &OverlayFsLayout) -> Result<OverlayFsMountIdentity, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Restore normal owner permissions through metadata-only copy-up while
    /// retaining file contents in the immutable lower layer.
    #[cfg(target_os = "linux")]
    pub fn make_view_owner_writable(
        layout: &OverlayFsLayout,
        identity: &OverlayFsMountIdentity,
    ) -> Result<(), StorageError> {
        overlayfs::make_view_owner_writable(layout, identity)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn make_view_owner_writable(
        _layout: &OverlayFsLayout,
        _identity: &OverlayFsMountIdentity,
    ) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Persist a private recovery marker before issuing the mount syscall.
    #[cfg(target_os = "linux")]
    pub fn arm_recovery(layout: &OverlayFsLayout, token: &str) -> Result<(), StorageError> {
        overlayfs::arm_recovery(layout, token)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn arm_recovery(_layout: &OverlayFsLayout, _token: &str) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Recover a mount created after durable intent but before its mount ID
    /// reached the journal.
    #[cfg(target_os = "linux")]
    pub fn recover_mount(
        layout: &OverlayFsLayout,
        context: &OverlayFsMountContext,
        token: &str,
    ) -> Result<OverlayFsRecoveryState, StorageError> {
        overlayfs::recover_mount(layout, context, token)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn recover_mount(
        _layout: &OverlayFsLayout,
        _context: &OverlayFsMountContext,
        _token: &str,
    ) -> Result<OverlayFsRecoveryState, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Remove the recovery marker after the journal durably records mount ID.
    #[cfg(target_os = "linux")]
    pub fn clear_recovery(layout: &OverlayFsLayout, token: &str) -> Result<(), StorageError> {
        overlayfs::clear_recovery(layout, token)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn clear_recovery(_layout: &OverlayFsLayout, _token: &str) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Remove a prepared, unmounted layout only in the persisted namespace.
    #[cfg(target_os = "linux")]
    pub fn remove_unmounted_private_layers(
        layout: &OverlayFsLayout,
        context: &OverlayFsMountContext,
    ) -> Result<(), StorageError> {
        overlayfs::remove_unmounted_private_layers(layout, context)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn remove_unmounted_private_layers(
        _layout: &OverlayFsLayout,
        _context: &OverlayFsMountContext,
    ) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Inspect one journaled mount without adopting an unrelated mount.
    #[cfg(target_os = "linux")]
    pub fn mount_state(
        layout: &OverlayFsLayout,
        identity: &OverlayFsMountIdentity,
    ) -> Result<OverlayFsMountState, StorageError> {
        overlayfs::mount_state(layout, identity)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn mount_state(
        _layout: &OverlayFsLayout,
        _identity: &OverlayFsMountIdentity,
    ) -> Result<OverlayFsMountState, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Unmount only when the visible mount still has the journaled identity.
    #[cfg(target_os = "linux")]
    pub fn unmount(
        layout: &OverlayFsLayout,
        identity: &OverlayFsMountIdentity,
    ) -> Result<bool, StorageError> {
        match overlayfs::unmount(layout, identity) {
            Ok(unmounted) => Ok(unmounted),
            Err(error) if overlayfs::storage_permission_denied(&error) => {
                match overlayfs_helper::unmount(layout, identity) {
                    Ok(Some(unmounted)) => Ok(unmounted),
                    Ok(None) => Err(error),
                    Err(detail) => Err(StorageError::OverlayFsHelper {
                        operation: "unmount an identity-checked view",
                        path: layout.merged.clone(),
                        detail,
                    }),
                }
            }
            Err(error) => Err(error),
        }
    }

    #[cfg(not(target_os = "linux"))]
    pub fn unmount(
        _layout: &OverlayFsLayout,
        _identity: &OverlayFsMountIdentity,
    ) -> Result<bool, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Remove private upper/work state after the identified mount is absent.
    #[cfg(target_os = "linux")]
    pub fn remove_private_layers(
        layout: &OverlayFsLayout,
        identity: &OverlayFsMountIdentity,
    ) -> Result<(), StorageError> {
        overlayfs::remove_private_layers(layout, identity)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn remove_private_layers(
        _layout: &OverlayFsLayout,
        _identity: &OverlayFsMountIdentity,
    ) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }

    /// Privileged helper entry point for one validated mount.
    #[doc(hidden)]
    #[cfg(target_os = "linux")]
    pub fn helper_mount(
        layout_root: &Path,
        lower: &Path,
        merged: &Path,
        requester_uid: u32,
    ) -> Result<OverlayFsMountIdentity, StorageError> {
        let layout = overlayfs::load(layout_root, lower, merged)?;
        overlayfs::validate_helper_layout_owner(&layout, requester_uid)?;
        overlayfs::mount_for_owner(
            &layout,
            Some(requester_uid),
            OverlayFsMountProfile::PrivilegedTrustedXattr,
        )
    }

    /// Privileged helper entry point for one exact journaled unmount.
    #[doc(hidden)]
    #[cfg(target_os = "linux")]
    pub fn helper_unmount(
        layout_root: &Path,
        lower: &Path,
        merged: &Path,
        identity: &OverlayFsMountIdentity,
        requester_uid: u32,
        requester_gid: u32,
    ) -> Result<bool, StorageError> {
        if identity.profile != OverlayFsMountProfile::PrivilegedTrustedXattr {
            return Err(StorageError::InvalidOverlayFsLayout {
                path: merged.to_path_buf(),
                detail: "the elevated helper will unmount only a trusted-metadata view".to_owned(),
            });
        }
        let layout = overlayfs::load(layout_root, lower, merged)?;
        overlayfs::validate_helper_layout_owner(&layout, requester_uid)?;
        let unmounted = overlayfs::unmount_for_owner(&layout, identity, Some(requester_uid))?;
        overlayfs::reset_helper_work_directory(
            &layout,
            requester_uid,
            requester_gid,
            &identity.context(),
        )?;
        Ok(unmounted)
    }

    /// Privileged helper entry point for resetting only disposable work state.
    #[doc(hidden)]
    #[cfg(target_os = "linux")]
    pub fn helper_reset_work(
        layout_root: &Path,
        lower: &Path,
        merged: &Path,
        requester_uid: u32,
        requester_gid: u32,
        context: &OverlayFsMountContext,
    ) -> Result<(), StorageError> {
        let layout = overlayfs::load(layout_root, lower, merged)?;
        overlayfs::reset_helper_work_directory(&layout, requester_uid, requester_gid, context)
    }

    /// Whether `name` is a Riftri OverlayFS probe directory name.
    ///
    /// A failed probe unmount deliberately abandons its directory next to the
    /// user's worktrees instead of deleting layers under a live mount; this
    /// predicate lets diagnostics name those leftovers on every platform.
    pub fn is_abandoned_probe_name(name: &std::ffi::OsStr) -> bool {
        #[cfg(target_os = "linux")]
        const PREFIX: &str = overlayfs::ABANDONED_PROBE_PREFIX;
        #[cfg(not(target_os = "linux"))]
        const PREFIX: &str = ".riftri-overlay-probe-";
        name.to_str().is_some_and(|name| name.starts_with(PREFIX))
    }

    /// Remove one abandoned probe root only when the kernel mount inventory
    /// proves nothing is mounted at or below it; `Ok(false)` reports a still
    /// covered root that was deliberately left untouched.
    #[cfg(target_os = "linux")]
    pub fn remove_abandoned_probe_root(root: &Path) -> Result<bool, StorageError> {
        overlayfs::remove_abandoned_probe_root(root)
    }

    #[cfg(not(target_os = "linux"))]
    pub fn remove_abandoned_probe_root(_root: &Path) -> Result<bool, StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Linux OverlayFS",
        })
    }
}

#[cfg(target_os = "linux")]
mod overlayfs;
#[cfg(target_os = "linux")]
mod overlayfs_helper;

/// Windows ReFS block-clone operations.
pub struct RefsBlockCloner;

impl RefsBlockCloner {
    /// Clone an immutable base and restore owner permissions in one traversal.
    #[cfg(target_os = "windows")]
    pub fn clone_tree_owner_writable(
        source: &Path,
        destination: &Path,
    ) -> Result<(), StorageError> {
        refs::clone_tree_owner_writable(source, destination)
    }

    #[cfg(not(target_os = "windows"))]
    pub fn clone_tree_owner_writable(
        source: &Path,
        destination: &Path,
    ) -> Result<(), StorageError> {
        Self::clone_tree(source, destination)?;
        Self::make_tree_owner_writable(destination)
    }

    /// Actively verify ReFS block cloning and private-write isolation on the
    /// destination volume.
    #[cfg(target_os = "windows")]
    pub fn probe(destination: &Path) -> BackendCapability {
        let volume = match inspect_destination(destination) {
            Ok(volume) => volume,
            Err(error) => return unavailable(BackendKind::RefsBlockClone, &error),
        };
        if volume.read_only {
            return BackendCapability {
                kind: BackendKind::RefsBlockClone,
                status: CapabilityStatus::Unsupported,
                volume: Some(volume),
                explanation: "ReFS block cloning requires a writable destination volume".to_owned(),
                requires_explicit_fallback: false,
            };
        }
        if !volume.identity.filesystem.eq_ignore_ascii_case("ReFS") {
            let filesystem = volume.identity.filesystem.clone();
            return BackendCapability {
                kind: BackendKind::RefsBlockClone,
                status: CapabilityStatus::Unsupported,
                volume: Some(volume),
                explanation: format!(
                    "the Windows block-clone backend requires ReFS, not {filesystem}"
                ),
                requires_explicit_fallback: false,
            };
        }

        match refs::probe(&volume.probe_path) {
            Ok(()) => BackendCapability {
                kind: BackendKind::RefsBlockClone,
                status: CapabilityStatus::Supported,
                explanation: "active FSCTL_DUPLICATE_EXTENTS_TO_FILE probe succeeded on ReFS"
                    .to_owned(),
                volume: Some(volume),
                requires_explicit_fallback: false,
            },
            Err(error) => {
                use windows_sys::Win32::Foundation::{
                    ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SAME_DEVICE,
                    ERROR_NOT_SUPPORTED,
                };

                let status = match error.raw_os_error().map(|code| code as u32) {
                    Some(
                        ERROR_INVALID_FUNCTION
                        | ERROR_INVALID_PARAMETER
                        | ERROR_NOT_SAME_DEVICE
                        | ERROR_NOT_SUPPORTED,
                    ) => CapabilityStatus::Unsupported,
                    _ => CapabilityStatus::Unavailable,
                };
                BackendCapability {
                    kind: BackendKind::RefsBlockClone,
                    status,
                    explanation: format!(
                        "active FSCTL_DUPLICATE_EXTENTS_TO_FILE probe failed on ReFS: {error}"
                    ),
                    volume: Some(volume),
                    requires_explicit_fallback: false,
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    pub fn probe(destination: &Path) -> BackendCapability {
        BackendCapability {
            kind: BackendKind::RefsBlockClone,
            status: CapabilityStatus::Unsupported,
            volume: None,
            explanation: format!(
                "Windows ReFS block-clone probing is unavailable for {}",
                destination.display()
            ),
            requires_explicit_fallback: false,
        }
    }

    /// Clone a directory tree with ReFS block cloning. Unaligned file tails
    /// are copied as required by the ReFS cluster-alignment contract; a failed
    /// block-clone request is never replaced with a full-file copy.
    #[cfg(target_os = "windows")]
    pub fn clone_tree(source: &Path, destination: &Path) -> Result<(), StorageError> {
        refs::clone_tree(source, destination)
    }

    #[cfg(not(target_os = "windows"))]
    pub fn clone_tree(_source: &Path, _destination: &Path) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Windows ReFS block cloning",
        })
    }

    #[cfg(target_os = "windows")]
    pub fn make_tree_read_only(path: &Path) -> Result<(), StorageError> {
        refs::make_tree_read_only(path)
    }

    #[cfg(not(target_os = "windows"))]
    pub fn make_tree_read_only(_path: &Path) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Windows ReFS block cloning",
        })
    }

    #[cfg(target_os = "windows")]
    pub fn make_tree_owner_writable(path: &Path) -> Result<(), StorageError> {
        refs::make_tree_owner_writable(path)
    }

    #[cfg(not(target_os = "windows"))]
    pub fn make_tree_owner_writable(_path: &Path) -> Result<(), StorageError> {
        Err(StorageError::UnsupportedPlatform {
            backend: "Windows ReFS block cloning",
        })
    }
}

#[cfg(target_os = "windows")]
mod refs;

/// A storage strategy Riftri may eventually use to materialize a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BackendKind {
    ApfsClone,
    Reflink,
    OverlayFs,
    RefsBlockClone,
    FullCopyFallback,
}

impl BackendKind {
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ApfsClone => "APFS",
            Self::Reflink => "Linux reflink",
            Self::OverlayFs => "OverlayFS",
            Self::RefsBlockClone => "ReFS block clone",
            Self::FullCopyFallback => "full-copy fallback",
        }
    }

    /// Whether a view's measured per-tree `allocated_bytes` already excludes
    /// the shared base blocks.
    ///
    /// Copy-on-write backends (APFS clone, reflink, ReFS block clone) measure
    /// the whole materialized tree, so a view's allocation re-counts the base
    /// blocks it still shares; the CoW-aware total must subtract the base to
    /// avoid double-counting. OverlayFS instead measures only the private
    /// upper/work layers, which are already base-exclusive, so subtracting the
    /// base again would wrongly saturate the view to zero.
    pub const fn allocation_excludes_shared_base(self) -> bool {
        matches!(self, Self::OverlayFs)
    }
}

/// The result of probing one backend against a concrete destination volume.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum CapabilityStatus {
    /// A conservative inspection or artifact-clean active probe established
    /// that the destination supplies the required primitive.
    Supported,
    /// The destination was inspected and does not supply the primitive.
    Unsupported,
    /// The check could not establish a reliable answer.
    Unavailable,
}

impl CapabilityStatus {
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Supported => "supported",
            Self::Unsupported => "unsupported",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Identity of the volume that would contain the requested destination.
///
/// `device_id` is the platform device identifier. The filesystem name is part
/// of the identity so a reused device number cannot alias a differently
/// formatted volume during one Riftri state lifetime.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
pub struct VolumeIdentity {
    pub device_id: u64,
    pub filesystem: String,
}

/// Facts discovered about the destination's nearest existing ancestor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DestinationVolume {
    pub requested_path: PathBuf,
    pub probe_path: PathBuf,
    pub identity: VolumeIdentity,
    pub read_only: bool,
}

/// A destination-specific backend result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BackendCapability {
    pub kind: BackendKind,
    pub status: CapabilityStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub volume: Option<DestinationVolume>,
    pub explanation: String,
    /// Full copies are never selected unless the caller explicitly opts in.
    pub requires_explicit_fallback: bool,
}

/// Capability half of the storage backend contract.
///
/// Mutation methods will be added only with a concrete Milestone 2 backend and
/// its rollback tests. This prevents the foundation from exposing an unsafe,
/// partially specified creation API.
pub trait StorageBackend {
    fn kind(&self) -> BackendKind;
    fn probe(&self, destination: &Path) -> BackendCapability;
}

/// Probe every backend relevant to this build against `destination`.
///
/// A destination does not need to exist yet. Its nearest existing ancestor is
/// used, which is the volume on which a new child would normally be created.
pub fn probe_backends(destination: &Path) -> Vec<BackendCapability> {
    let volume = inspect_destination(destination);
    let mut capabilities = platform_capabilities(&volume);
    capabilities.push(fallback_capability(&volume));
    capabilities
}

fn fallback_capability(volume: &Result<DestinationVolume, VolumeProbeError>) -> BackendCapability {
    match volume {
        Ok(volume) if volume.read_only => BackendCapability {
            kind: BackendKind::FullCopyFallback,
            status: CapabilityStatus::Unsupported,
            volume: Some(volume.clone()),
            explanation: "destination volume is read-only".to_owned(),
            requires_explicit_fallback: true,
        },
        Ok(volume) => BackendCapability {
            kind: BackendKind::FullCopyFallback,
            status: CapabilityStatus::Supported,
            volume: Some(volume.clone()),
            explanation: "ordinary Git worktree; available only when explicitly allowed".to_owned(),
            requires_explicit_fallback: true,
        },
        Err(error) => unavailable(BackendKind::FullCopyFallback, error),
    }
}

fn unavailable(kind: BackendKind, error: &VolumeProbeError) -> BackendCapability {
    BackendCapability {
        kind,
        status: CapabilityStatus::Unavailable,
        volume: None,
        explanation: error.message.clone(),
        requires_explicit_fallback: kind == BackendKind::FullCopyFallback,
    }
}

#[derive(Debug)]
struct VolumeProbeError {
    message: String,
}

impl VolumeProbeError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

fn nearest_existing_ancestor(destination: &Path) -> Result<PathBuf, VolumeProbeError> {
    let absolute = if destination.is_absolute() {
        destination.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| VolumeProbeError::new(format!("resolve current directory: {error}")))?
            .join(destination)
    };

    for candidate in absolute.ancestors() {
        match std::fs::metadata(candidate) {
            Ok(metadata) if metadata.is_dir() => {
                return std::fs::canonicalize(candidate).map_err(|error| {
                    VolumeProbeError::new(format!(
                        "resolve destination ancestor {}: {error}",
                        candidate.display()
                    ))
                });
            }
            Ok(_) => {
                return Err(VolumeProbeError::new(format!(
                    "destination ancestor {} is not a directory",
                    candidate.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                return Err(VolumeProbeError::new(format!(
                    "inspect destination ancestor {}: {error}",
                    candidate.display()
                )));
            }
        }
    }

    Err(VolumeProbeError::new(format!(
        "no existing ancestor for destination {}",
        destination.display()
    )))
}

#[cfg(unix)]
fn inspect_destination(destination: &Path) -> Result<DestinationVolume, VolumeProbeError> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;

    let probe_path = nearest_existing_ancestor(destination)?;
    let metadata = std::fs::metadata(&probe_path).map_err(|error| {
        VolumeProbeError::new(format!(
            "inspect destination volume at {}: {error}",
            probe_path.display()
        ))
    })?;
    let path = std::ffi::CString::new(probe_path.as_os_str().as_bytes())
        .map_err(|_| VolumeProbeError::new("destination path contains an embedded NUL byte"))?;
    let mut stats = std::mem::MaybeUninit::<libc::statfs>::uninit();

    // SAFETY: `path` is NUL-terminated and `stats` points to writable,
    // correctly aligned storage. A successful statfs call initializes it.
    let result = unsafe { libc::statfs(path.as_ptr(), stats.as_mut_ptr()) };
    if result != 0 {
        return Err(VolumeProbeError::new(format!(
            "inspect filesystem for {}: {}",
            probe_path.display(),
            std::io::Error::last_os_error()
        )));
    }

    // SAFETY: statfs returned success above.
    let stats = unsafe { stats.assume_init() };
    let filesystem = filesystem_name(&stats);
    let mut volume_stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is NUL-terminated and `volume_stats` is valid writable
    // storage. A successful statvfs call initializes the value.
    let result = unsafe { libc::statvfs(path.as_ptr(), volume_stats.as_mut_ptr()) };
    if result != 0 {
        return Err(VolumeProbeError::new(format!(
            "inspect filesystem flags for {}: {}",
            probe_path.display(),
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: statvfs returned success above.
    let volume_stats = unsafe { volume_stats.assume_init() };
    let read_only = volume_stats.f_flag & libc::ST_RDONLY as libc::c_ulong != 0;

    Ok(DestinationVolume {
        requested_path: destination.to_path_buf(),
        probe_path,
        identity: VolumeIdentity {
            device_id: metadata.dev(),
            filesystem,
        },
        read_only,
    })
}

#[cfg(target_os = "macos")]
fn filesystem_name(stats: &libc::statfs) -> String {
    let bytes = stats
        .f_fstypename
        .iter()
        .copied()
        .take_while(|byte| *byte != 0)
        .map(|byte| byte as u8)
        .collect::<Vec<_>>();
    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(target_os = "linux")]
fn filesystem_name(stats: &libc::statfs) -> String {
    const BTRFS_SUPER_MAGIC: u64 = 0x9123_683e;
    const XFS_SUPER_MAGIC: u64 = 0x5846_5342;
    const OVERLAYFS_SUPER_MAGIC: u64 = 0x794c_7630;
    // `as _` rather than `as u64`: f_type is __fsword_t (i64) against glibc
    // and c_ulong (u64) against musl, so naming the target type makes the
    // cast redundant on one of them. The match arms below pin the type.
    let filesystem_magic = stats.f_type as _;

    match filesystem_magic {
        BTRFS_SUPER_MAGIC => "btrfs".to_owned(),
        XFS_SUPER_MAGIC => "xfs".to_owned(),
        OVERLAYFS_SUPER_MAGIC => "overlayfs".to_owned(),
        other => format!("linux-magic-0x{other:x}"),
    }
}

#[cfg(all(unix, not(any(target_os = "macos", target_os = "linux"))))]
fn filesystem_name(_stats: &libc::statfs) -> String {
    "unknown-unix-filesystem".to_owned()
}

#[cfg(target_os = "windows")]
fn inspect_destination(destination: &Path) -> Result<DestinationVolume, VolumeProbeError> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::{GetVolumeInformationW, GetVolumePathNameW};
    use windows_sys::Win32::System::SystemServices::FILE_READ_ONLY_VOLUME;

    const WINDOWS_MAX_PATH: usize = 32_768;

    let probe_path = nearest_existing_ancestor(destination)?;
    let mut wide_path = probe_path.as_os_str().encode_wide().collect::<Vec<_>>();
    wide_path.push(0);
    let mut volume_path = vec![0_u16; WINDOWS_MAX_PATH];

    // SAFETY: the input is NUL-terminated and the output buffer is writable
    // for the length passed to Windows.
    let succeeded = unsafe {
        GetVolumePathNameW(
            wide_path.as_ptr(),
            volume_path.as_mut_ptr(),
            volume_path.len() as u32,
        )
    };
    if succeeded == 0 {
        return Err(VolumeProbeError::new(format!(
            "resolve volume for {}: {}",
            probe_path.display(),
            std::io::Error::last_os_error()
        )));
    }

    let mut serial = 0_u32;
    let mut flags = 0_u32;
    let mut filesystem = vec![0_u16; 256];
    // SAFETY: the root path is a NUL-terminated buffer produced by Windows;
    // optional output pointers are null and all provided outputs are writable.
    let succeeded = unsafe {
        GetVolumeInformationW(
            volume_path.as_ptr(),
            std::ptr::null_mut(),
            0,
            &mut serial,
            std::ptr::null_mut(),
            &mut flags,
            filesystem.as_mut_ptr(),
            filesystem.len() as u32,
        )
    };
    if succeeded == 0 {
        return Err(VolumeProbeError::new(format!(
            "inspect volume for {}: {}",
            probe_path.display(),
            std::io::Error::last_os_error()
        )));
    }

    let filesystem_length = filesystem
        .iter()
        .position(|character| *character == 0)
        .unwrap_or(filesystem.len());
    let filesystem = String::from_utf16_lossy(&filesystem[..filesystem_length]);

    Ok(DestinationVolume {
        requested_path: destination.to_path_buf(),
        probe_path,
        identity: VolumeIdentity {
            device_id: u64::from(serial),
            filesystem,
        },
        read_only: flags & FILE_READ_ONLY_VOLUME != 0,
    })
}

#[cfg(not(any(unix, target_os = "windows")))]
fn inspect_destination(destination: &Path) -> Result<DestinationVolume, VolumeProbeError> {
    Err(VolumeProbeError::new(format!(
        "volume identity probing is not implemented on {} for {}",
        std::env::consts::OS,
        destination.display()
    )))
}

#[cfg(target_os = "macos")]
fn platform_capabilities(
    volume: &Result<DestinationVolume, VolumeProbeError>,
) -> Vec<BackendCapability> {
    vec![match volume {
        Ok(volume) if volume.read_only => BackendCapability {
            kind: BackendKind::ApfsClone,
            status: CapabilityStatus::Unsupported,
            volume: Some(volume.clone()),
            explanation: "APFS clone creation requires a writable destination volume".to_owned(),
            requires_explicit_fallback: false,
        },
        Ok(volume) if volume.identity.filesystem.eq_ignore_ascii_case("apfs") => {
            BackendCapability {
                kind: BackendKind::ApfsClone,
                status: CapabilityStatus::Supported,
                volume: Some(volume.clone()),
                explanation: "destination is on a writable APFS volume with native clone support"
                    .to_owned(),
                requires_explicit_fallback: false,
            }
        }
        Ok(volume) => BackendCapability {
            kind: BackendKind::ApfsClone,
            status: CapabilityStatus::Unsupported,
            volume: Some(volume.clone()),
            explanation: format!(
                "destination filesystem is {}, not APFS",
                volume.identity.filesystem
            ),
            requires_explicit_fallback: false,
        },
        Err(error) => unavailable(BackendKind::ApfsClone, error),
    }]
}

#[cfg(target_os = "linux")]
fn platform_capabilities(
    volume: &Result<DestinationVolume, VolumeProbeError>,
) -> Vec<BackendCapability> {
    let reflink = match volume {
        Ok(volume) if volume.read_only => BackendCapability {
            kind: BackendKind::Reflink,
            status: CapabilityStatus::Unsupported,
            volume: Some(volume.clone()),
            explanation: "reflinks require a writable destination volume".to_owned(),
            requires_explicit_fallback: false,
        },
        Ok(volume) if volume.identity.filesystem == "btrfs" => BackendCapability {
            kind: BackendKind::Reflink,
            status: CapabilityStatus::Supported,
            volume: Some(volume.clone()),
            explanation: "destination is on Btrfs, which provides native reflinks".to_owned(),
            requires_explicit_fallback: false,
        },
        Ok(volume) if volume.identity.filesystem == "xfs" => BackendCapability {
            kind: BackendKind::Reflink,
            status: CapabilityStatus::Unavailable,
            volume: Some(volume.clone()),
            explanation:
                "XFS detected; its reflink feature cannot be confirmed without an active probe"
                    .to_owned(),
            requires_explicit_fallback: false,
        },
        Ok(volume) => BackendCapability {
            kind: BackendKind::Reflink,
            status: CapabilityStatus::Unsupported,
            volume: Some(volume.clone()),
            explanation: format!(
                "no read-only reflink proof is available for {}",
                volume.identity.filesystem
            ),
            requires_explicit_fallback: false,
        },
        Err(error) => unavailable(BackendKind::Reflink, error),
    };

    let overlay_available = std::fs::read_to_string("/proc/filesystems")
        .map(|filesystems| {
            filesystems
                .lines()
                .any(|line| line.split_whitespace().last() == Some("overlay"))
        })
        .ok();
    let overlay = match (volume, overlay_available) {
        (Ok(volume), _) if volume.read_only => BackendCapability {
            kind: BackendKind::OverlayFs,
            status: CapabilityStatus::Unsupported,
            volume: Some(volume.clone()),
            explanation: "OverlayFS needs writable upper and work directories".to_owned(),
            requires_explicit_fallback: false,
        },
        (Ok(volume), Some(true)) => BackendCapability {
            kind: BackendKind::OverlayFs,
            status: CapabilityStatus::Unavailable,
            volume: Some(volume.clone()),
            explanation: "kernel OverlayFS is present; mount permission and upper-volume compatibility require an active probe"
                .to_owned(),
            requires_explicit_fallback: false,
        },
        (Ok(volume), Some(false)) => BackendCapability {
            kind: BackendKind::OverlayFs,
            status: CapabilityStatus::Unsupported,
            volume: Some(volume.clone()),
            explanation: "the running kernel does not advertise OverlayFS".to_owned(),
            requires_explicit_fallback: false,
        },
        (Ok(volume), None) => BackendCapability {
            kind: BackendKind::OverlayFs,
            status: CapabilityStatus::Unavailable,
            volume: Some(volume.clone()),
            explanation: "could not inspect /proc/filesystems".to_owned(),
            requires_explicit_fallback: false,
        },
        (Err(error), _) => unavailable(BackendKind::OverlayFs, error),
    };

    vec![reflink, overlay]
}

#[cfg(target_os = "windows")]
fn platform_capabilities(
    volume: &Result<DestinationVolume, VolumeProbeError>,
) -> Vec<BackendCapability> {
    vec![match volume {
        Ok(volume) if volume.read_only => BackendCapability {
            kind: BackendKind::RefsBlockClone,
            status: CapabilityStatus::Unsupported,
            volume: Some(volume.clone()),
            explanation: "ReFS block cloning requires a writable destination volume".to_owned(),
            requires_explicit_fallback: false,
        },
        Ok(volume) if volume.identity.filesystem.eq_ignore_ascii_case("ReFS") => {
            BackendCapability {
                kind: BackendKind::RefsBlockClone,
                status: CapabilityStatus::Unavailable,
                volume: Some(volume.clone()),
                explanation: "ReFS detected; block cloning requires an active private-write probe"
                    .to_owned(),
                requires_explicit_fallback: false,
            }
        }
        Ok(volume) => BackendCapability {
            kind: BackendKind::RefsBlockClone,
            status: CapabilityStatus::Unsupported,
            volume: Some(volume.clone()),
            explanation: format!(
                "the Windows block-clone backend requires ReFS, not {}",
                volume.identity.filesystem
            ),
            requires_explicit_fallback: false,
        },
        Err(error) => unavailable(BackendKind::RefsBlockClone, error),
    }]
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn platform_capabilities(
    _volume: &Result<DestinationVolume, VolumeProbeError>,
) -> Vec<BackendCapability> {
    Vec::new()
}

#[cfg(all(test, target_os = "macos"))]
#[path = "capability_hegel_tests.rs"]
mod capability_hegel_tests;

#[cfg(all(test, unix))]
#[path = "umask_hegel_tests.rs"]
mod umask_hegel_tests;

#[cfg(all(test, target_os = "macos"))]
#[path = "unsupported_backend_hegel_tests.rs"]
mod unsupported_backend_hegel_tests;

#[cfg(test)]
mod tests {
    use tempfile::tempdir;

    use super::{BackendKind, CapabilityStatus, probe_backends};

    #[test]
    fn capability_status_names_are_stable_and_human_readable() {
        assert_eq!(CapabilityStatus::Supported.display_name(), "supported");
        assert_eq!(CapabilityStatus::Unsupported.display_name(), "unsupported");
        assert_eq!(CapabilityStatus::Unavailable.display_name(), "unavailable");
    }

    #[test]
    fn probes_the_volume_of_a_missing_destination_via_its_parent() {
        let directory = tempdir().expect("temporary directory");
        let destination = directory.path().join("missing").join("worktree");

        let capabilities = probe_backends(&destination);

        assert!(!capabilities.is_empty());
        assert!(capabilities.iter().all(|capability| {
            capability
                .volume
                .as_ref()
                .is_some_and(|volume| volume.requested_path == destination)
        }));
    }

    #[test]
    fn reports_an_explicit_full_copy_fallback() {
        let directory = tempdir().expect("temporary directory");

        let capabilities = probe_backends(directory.path());
        let fallback = capabilities
            .iter()
            .find(|capability| capability.kind == BackendKind::FullCopyFallback)
            .expect("fallback result");

        assert!(fallback.requires_explicit_fallback);
        assert_ne!(fallback.status, CapabilityStatus::Unavailable);
    }

    #[test]
    fn an_uninspectable_destination_is_unavailable() {
        let directory = tempdir().expect("temporary directory");
        let file = directory.path().join("file");
        std::fs::write(&file, b"not a directory").expect("write fixture file");
        let capabilities = probe_backends(&file.join("child"));

        assert!(
            capabilities
                .iter()
                .all(|capability| capability.status == CapabilityStatus::Unavailable)
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn apfs_probe_distinguishes_supported_and_unsupported_volumes() {
        use std::path::PathBuf;

        use super::{DestinationVolume, VolumeIdentity, platform_capabilities};

        let volume = |filesystem: &str| DestinationVolume {
            requested_path: PathBuf::from("/destination"),
            probe_path: PathBuf::from("/"),
            identity: VolumeIdentity {
                device_id: 1,
                filesystem: filesystem.to_owned(),
            },
            read_only: false,
        };

        let supported = platform_capabilities(&Ok(volume("apfs")));
        let unsupported = platform_capabilities(&Ok(volume("hfs")));

        assert_eq!(supported[0].status, CapabilityStatus::Supported);
        assert_eq!(unsupported[0].status, CapabilityStatus::Unsupported);
    }

    #[cfg(unix)]
    #[test]
    fn writable_bits_track_the_umask() {
        use super::writable_bits_for_umask;

        // A permissive `umask 002` (or `core.sharedRepository=group`) keeps the
        // group write bit; the stricter `umask 022` default does not.
        assert_eq!(writable_bits_for_umask(0o002), 0o220);
        assert_eq!(writable_bits_for_umask(0o022), 0o200);
        assert_eq!(writable_bits_for_umask(0o000), 0o222);
        assert_eq!(writable_bits_for_umask(0o222), 0o000);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_clone_regains_write_bits_matching_a_normal_checkout() {
        use super::writable_bits_for_umask;

        // A file cloned from a read-only base inherits `0o444`. Restoring the
        // umask-appropriate write bits must reproduce what a plain
        // `git worktree add` would leave behind.
        let cloned = 0o444;
        assert_eq!(cloned | writable_bits_for_umask(0o002), 0o664);
        assert_eq!(cloned | writable_bits_for_umask(0o022), 0o644);
    }

    #[cfg(unix)]
    #[test]
    fn a_read_only_clone_directory_regains_write_bits_matching_a_normal_checkout() {
        use super::writable_bits_for_umask;

        // `make_tree_read_only` clears every write bit, so a `0o775` directory
        // becomes `0o555`. Restoring owner traversal (`0o700`) plus the
        // umask-appropriate write bits must reproduce what a plain
        // `git worktree add` would leave behind, so a second group member can
        // still create, rename, and delete entries inside the directory.
        let cloned = 0o555;
        assert_eq!(cloned | 0o700 | writable_bits_for_umask(0o002), 0o775);
        assert_eq!(cloned | 0o700 | writable_bits_for_umask(0o022), 0o755);
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_umask_reads_preserve_creation_permissions() {
        use std::os::unix::fs::PermissionsExt;
        const CHILD: &str = "RIFTRI_TEST_UMASK_CHILD";
        if let Ok(mask) = std::env::var(CHILD) {
            let mask = u32::from_str_radix(&mask, 8).unwrap();
            let fixture = tempfile::tempdir().unwrap();
            // SAFETY: only this isolated child process changes its mask, before
            // starting any workers. The parent test suite is unaffected.
            unsafe {
                libc::umask(mask as libc::mode_t);
            }
            assert_eq!(super::inherited_umask().unwrap(), mask);
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| {
                        for _ in 0..128 {
                            assert_eq!(super::current_umask().unwrap(), mask);
                        }
                    });
                }
                for i in 0..512 {
                    let path = fixture.path().join(i.to_string());
                    std::fs::write(&path, b"private").unwrap();
                    assert_eq!(
                        std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
                        0o666 & !mask
                    );
                }
            });
            // SAFETY: workers have joined; read and restore the child's mask.
            let observed = unsafe { libc::umask(mask as libc::mode_t) };
            #[allow(clippy::useless_conversion)]
            let observed = u32::from(observed);
            assert_eq!(observed, mask);
            return;
        }
        for mask in ["077", "002"] {
            let output = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "tests::concurrent_umask_reads_preserve_creation_permissions",
                    "--nocapture",
                ])
                .env(CHILD, mask)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "mask {mask}: {}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn umask_parser_rejects_missing_or_non_octal_values() {
        assert_eq!(super::parse_umask(b"0077\n").unwrap(), 0o077);
        assert_eq!(super::parse_umask(b"\t0002").unwrap(), 0o002);
        for invalid in [
            b"".as_slice(),
            b"888",
            b"1000",
            b"-1",
            b"+22",
            b"u=rwx",
            b"022\n077",
            b"\xff",
        ] {
            assert!(super::parse_umask(invalid).is_err(), "{invalid:?}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn reading_the_umask_leaves_it_unchanged() {
        use super::current_umask;

        let observed = current_umask().unwrap();
        assert_eq!(observed, current_umask().unwrap());
        assert_eq!(observed & !0o777, 0);
    }
}
