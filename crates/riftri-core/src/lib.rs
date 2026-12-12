//! High-level, non-destructive orchestration and product policy.

use std::path::{Path, PathBuf};

use riftri_git::{Git, GitInfo, ObjectId, RepositoryIdentity, RepositoryInfo};
use riftri_storage::{BackendCapability, BackendKind, VolumeIdentity, probe_backends};
use serde::{Deserialize, Serialize};
use thiserror::Error;

mod activation;
#[cfg(any(target_os = "macos", target_os = "linux", target_os = "windows"))]
mod base_integrity;
mod durability;
mod journal;
mod metadata;
pub mod progress;
mod shell;
#[cfg(test)]
mod test_hooks;
#[cfg(all(
    test,
    any(
        target_os = "macos",
        all(
            feature = "native-cow-integration",
            any(target_os = "linux", target_os = "windows")
        )
    )
))]
#[path = "../tests/support/mod.rs"]
mod test_support;
mod worktree;

pub use activation::{
    ActivationError, BYPASS_ENV, CACHE_DIR_ENV, GitProxyOutcome, GitProxyPlan,
    PROCESS_SHIM_DIR_ENV, PROCESS_SHIM_DIR_PREFIX, RepositoryActivation, SHIM_ACTIVE_ENV,
    ShellActivationStatus, delegate_stripped_shim_invocation, disable_repository,
    enable_repository, execute_scoped_command, execute_scoped_command_in_worktree,
    install_overlayfs_helper, plan_git_command, prepare_posix_shell_deactivation,
    prepare_posix_shell_hook, prepare_powershell_deactivation, prepare_powershell_hook,
    proxy_git_command, repository_activation, shell_activation_status, shim_environment_complete,
    stripped_shim_scope_detected,
};
pub use metadata::{
    MAX_METADATA_ENTRIES, MAX_METADATA_KEY_BYTES, MAX_METADATA_VALUE_BYTES, WORKTREE_METADATA_ENV,
    WorktreeMetadata, display_metadata_value,
};
pub use riftri_git::{GitError, REAL_GIT_ENV, allow_direct_queries as allow_direct_git_queries};

/// Whether a failure means the caller is not inside a Git repository.
///
/// The cause is the same everywhere, but each entry point wraps it
/// differently: `WorktreeError` from the worktree commands, `ActivationError`
/// from `status`, `gc`, and `repair`. Both wrap it with
/// `#[error(transparent)]`, which forwards `source()` to the inner error's
/// *source* rather than exposing the inner error itself — so walking an error
/// chain never observes the `GitError`. Keeping the list of wrappers here
/// means a caller classifying failures cannot see one route and miss another,
/// which is exactly how the two diverged before (#398).
pub fn is_absent_repository(error: &(dyn std::error::Error + 'static)) -> bool {
    if matches!(
        error.downcast_ref::<GitError>(),
        Some(GitError::RepositoryAbsent { .. })
    ) {
        return true;
    }
    if matches!(
        error.downcast_ref::<WorktreeError>(),
        Some(WorktreeError::Git(GitError::RepositoryAbsent { .. }))
    ) {
        return true;
    }
    matches!(
        error.downcast_ref::<ActivationError>(),
        Some(ActivationError::Git(GitError::RepositoryAbsent { .. }))
    )
}
/// The machine code for a request refused for a reason retrying cannot
/// change and no Riftri command can repair, or `None` for anything else.
///
/// - `bare-repository`: a command that needs a working tree was run in a bare
///   repository.
/// - `invalid-state-directory`: a state path is a regular file or a symbolic
///   link. Riftri never follows a link for its own state, and nothing turns a
///   file into a state directory, so suggesting `riftri repair` or
///   `riftri status` against it only produced a loop between the two (#425).
/// - `invalid-worktree-binding`: `riftri exec --worktree` did not name the
///   exact root of a registered Git worktree, so the command never started.
/// - `unsupported-git-version`: the Git Riftri would delegate to is older than
///   [`riftri_git::MINIMUM_GIT_VERSION`], so `riftri enable`, `riftri exec`,
///   or a shell hook refused before changing anything.
///
/// Like [`is_absent_repository`], each wrapper is matched explicitly:
/// `#[error(transparent)]` forwards `source()` past the inner error, so walking
/// the chain alone never observes it. Apply this to every error in the chain.
pub fn policy_refusal_code(error: &(dyn std::error::Error + 'static)) -> Option<&'static str> {
    use journal::JournalError::InvalidStateDirectory;
    if matches!(
        error.downcast_ref::<ActivationError>(),
        Some(ActivationError::BareRepository)
    ) {
        return Some("bare-repository");
    }
    let invalid_state = matches!(
        error.downcast_ref::<journal::JournalError>(),
        Some(InvalidStateDirectory { .. })
    ) || matches!(
        error.downcast_ref::<WorktreeError>(),
        Some(WorktreeError::Journal(InvalidStateDirectory { .. }))
    ) || matches!(
        error.downcast_ref::<ActivationError>(),
        Some(ActivationError::Worktree(WorktreeError::Journal(
            InvalidStateDirectory { .. }
        )))
    );
    if invalid_state {
        return Some("invalid-state-directory");
    }
    if matches!(
        error.downcast_ref::<ActivationError>(),
        Some(ActivationError::UnsupportedGitVersion { .. })
    ) {
        return Some("unsupported-git-version");
    }
    // `riftri exec --worktree` that names no registered worktree root: the
    // command was never started, and only a different path can succeed.
    matches!(
        error.downcast_ref::<ActivationError>(),
        Some(ActivationError::WorktreeBinding(_))
    )
    .then_some("invalid-worktree-binding")
}

/// Whether one typed failure means the underlying volume is out of storage.
///
/// Callers should apply this to every error in their wrapper's source chain.
/// The explicit wrapper cases preserve failures that contain more than one
/// cause, such as an add whose operation and rollback both failed.
pub fn is_storage_full(error: &(dyn std::error::Error + 'static)) -> bool {
    if error
        .downcast_ref::<std::io::Error>()
        .is_some_and(worktree::io_error_is_storage_full)
    {
        return true;
    }
    if error
        .downcast_ref::<WorktreeError>()
        .is_some_and(WorktreeError::contains_storage_full)
        || error
            .downcast_ref::<GitError>()
            .is_some_and(worktree::git_reported_storage_full)
    {
        return true;
    }
    match error.downcast_ref::<ActivationError>() {
        Some(ActivationError::Worktree(worktree)) => worktree.contains_storage_full(),
        Some(ActivationError::Git(git)) => worktree::git_reported_storage_full(git),
        _ => false,
    }
}
pub use shell::{
    command_path, repair_command, shell_quoted_path, status_command, unregister_state_command,
};
pub use worktree::{
    AddWorktreeRequest, AddWorktreeResult, AllStatesWorktreeInventory, BaseCountImpact,
    BaseStorageAccounting, CompactWorktreeRequest, CompactWorktreeResult,
    GarbageCollectionCandidate, GarbageCollectionReport, ManagedWorktreeInspection,
    MoveWorktreeRequest, MoveWorktreeResult, PostCheckoutOutcome, ProtectedBase,
    PruneWorktreesRequest, PruneWorktreesResult, RecoveryReport, RelocatedWorktree,
    RemoveWorktreeRequest, RemoveWorktreeResult, StateDiagnosticIssue, StateDirectorySource,
    StateWorktreeInventory, StorageAccountingReport, ViewStorageAccounting, WorktreeError,
    WorktreeHistoryEntry, WorktreeHistoryReport, WorktreeHistoryState, WorktreeMode,
    WorktreeMountStatus, add_worktree, add_worktree_with_metadata, compact_worktree,
    default_state_directory, force_remove_worktree, forget_missing_state_directory,
    garbage_collect, inspect_managed_worktrees, is_managed_worktree,
    managed_worktree_state_directory, move_worktree, prune_worktrees,
    recover_incomplete_operations, recovery_pending_error, remove_worktree, storage_accounting,
    validate_new_worktree_destination, worktree_history, worktree_inventory,
    worktree_inventory_across_states,
};

/// A diagnostic check and its optional failure explanation.
#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic<T> {
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<T>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl<T> Diagnostic<T> {
    fn success(value: T) -> Self {
        Self {
            available: true,
            value: Some(value),
            error: None,
        }
    }

    fn failure(error: impl Into<String>) -> Self {
        Self {
            available: false,
            value: None,
            error: Some(error.into()),
        }
    }
}

/// Read-only snapshot produced by `riftri doctor`.
#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    pub project_stage: &'static str,
    pub operating_system: &'static str,
    pub architecture: &'static str,
    pub cow_backend_active: bool,
    pub repository_enabled: Option<bool>,
    pub git_shim_active: bool,
    pub git: Diagnostic<GitInfo>,
    pub repository: Diagnostic<RepositoryInfo>,
    pub repository_compatibility: Diagnostic<RepositoryCompatibilityReport>,
    pub destination_readiness: DestinationReadiness,
    pub storage_capabilities: Vec<BackendCapability>,
}

/// Overall result of checking whether an optimized add can target one path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum DestinationReadinessStatus {
    Ready,
    NeedsActivation,
    Blocked,
}

/// Whether Linux OverlayFS needs and can use Riftri's narrow mount helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum OverlayFsHelperReadiness {
    NotApplicable,
    NotRequired,
    Ready,
    Unavailable,
}

/// One actionable reason a destination is not ready for transparent adds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DestinationReadinessBlocker {
    pub kind: &'static str,
    pub explanation: String,
    pub remedy: String,
}

/// Destination-specific preflight for the preferred `riftri exec` workflow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DestinationReadiness {
    pub destination: PathBuf,
    pub status: DestinationReadinessStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backend: Option<riftri_storage::BackendKind>,
    pub copy_on_write: bool,
    pub overlayfs_helper: OverlayFsHelperReadiness,
    pub blockers: Vec<DestinationReadinessBlocker>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_command: Option<String>,
}

/// One reason an exact Git tree cannot use the current optimized checkout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RepositoryCompatibilityBlockerKind {
    InTreeAttributes,
    EffectiveAttributes,
    GitLfs,
    Submodules,
    SparseCheckout,
    CheckoutConfiguration,
}

impl RepositoryCompatibilityBlockerKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InTreeAttributes => "in-tree-attributes",
            Self::EffectiveAttributes => "effective-attributes",
            Self::GitLfs => "git-lfs",
            Self::Submodules => "submodules",
            Self::SparseCheckout => "sparse-checkout",
            Self::CheckoutConfiguration => "checkout-configuration",
        }
    }
}

/// A specific checkout input that the current compatibility envelope rejects.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepositoryCompatibilityBlocker {
    pub kind: RepositoryCompatibilityBlockerKind,
    pub explanation: String,
}

/// Read-only compatibility result for one exact revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RepositoryCompatibilityReport {
    pub commit: ObjectId,
    pub tree: ObjectId,
    pub compatible: bool,
    pub blockers: Vec<RepositoryCompatibilityBlocker>,
}

/// One canonical input to checkout-byte semantics.
///
/// Inputs are byte strings rather than Rust `String`s because Git config,
/// attributes paths, sparse patterns, and filter definitions are not
/// universally UTF-8.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CheckoutProfileInput {
    pub key: Vec<u8>,
    pub value: Vec<u8>,
}

/// Versioned, canonical model of everything outside the Git tree that can
/// affect checked-out bytes.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CheckoutProfile {
    pub format_version: u16,
    pub inputs: Vec<CheckoutProfileInput>,
}

impl CheckoutProfile {
    pub const CURRENT_FORMAT_VERSION: u16 = 1;

    /// Build a deterministic profile independent of discovery order.
    pub fn new(mut inputs: Vec<CheckoutProfileInput>) -> Self {
        inputs.sort_unstable_by(|left, right| {
            left.key
                .cmp(&right.key)
                .then_with(|| left.value.cmp(&right.value))
        });
        inputs.dedup();
        Self {
            format_version: Self::CURRENT_FORMAT_VERSION,
            inputs,
        }
    }
}

/// Complete immutable-base cache identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BaseKey {
    pub repository: RepositoryIdentity,
    pub tree: ObjectId,
    pub checkout_profile: CheckoutProfile,
    pub volume: VolumeIdentity,
}

/// Durable phases of an explicit worktree-add transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum AddWorktreePhase {
    IntentRecorded,
    GitMetadataCreated,
    BaseReady,
    ViewCreated,
    GitPointerRestored,
    IndexSynchronized,
    CleanVerified,
    Active,
    RollbackPending,
    RolledBack,
}

/// Durable phases of an explicit worktree-removal transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum RemoveWorktreePhase {
    IntentRecorded,
    CleanVerified,
    WorktreeRemoved,
    BaseReleased,
    Complete,
    /// The removal was refused before anything was removed: the view is back
    /// at its path, still registered, so the worktree simply stays.
    Cancelled,
}

/// Durable phases of a managed worktree-move transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum MoveWorktreePhase {
    IntentRecorded,
    WorktreeMoved,
    AddJournalUpdated,
    Complete,
    /// Git refused the move and both paths proved nothing had changed.
    Cancelled,
}

/// Durable phases of a Git worktree-prune transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum PruneWorktreesPhase {
    IntentRecorded,
    GitMetadataPruned,
    Complete,
}

/// Durable phases of an immutable-base garbage-collection transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum GarbageCollectionPhase {
    IntentRecorded,
    MarkerRemoved,
    BaseQuarantined,
    Complete,
    Cancelled,
}

/// Durable phases of a clean managed-worktree compaction transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, PartialOrd, Ord)]
#[serde(rename_all = "kebab-case")]
pub enum CompactWorktreePhase {
    IntentRecorded,
    ReplacementReady,
    ReplacementActivated,
    AddJournalUpdated,
    Complete,
    Cancelled,
    /// A Git command ran in the old view after the swap, moving HEAD or the
    /// index with it, so that view, not the replacement, matches Git. The
    /// compaction is undone: the views are swapped back and it is cancelled.
    RestoringOriginal,
}

impl CompactWorktreePhase {
    /// Return whether a compaction journal may atomically advance to `next`.
    pub fn can_transition_to(self, next: Self) -> bool {
        use CompactWorktreePhase::{
            AddJournalUpdated, Cancelled, Complete, IntentRecorded, ReplacementActivated,
            ReplacementReady, RestoringOriginal,
        };

        matches!(
            (self, next),
            (IntentRecorded, ReplacementReady)
                | (ReplacementReady, ReplacementActivated)
                | (ReplacementActivated, AddJournalUpdated)
                | (AddJournalUpdated, Complete | RestoringOriginal)
                | (RestoringOriginal, Cancelled)
                | (IntentRecorded, Cancelled)
                | (ReplacementReady, Cancelled)
        )
    }
}

impl RemoveWorktreePhase {
    /// Return whether a removal journal may atomically advance to `next`.
    pub fn can_transition_to(self, next: Self) -> bool {
        use RemoveWorktreePhase::{
            BaseReleased, Cancelled, CleanVerified, Complete, IntentRecorded, WorktreeRemoved,
        };

        matches!(
            (self, next),
            (IntentRecorded, CleanVerified | Cancelled)
                | (CleanVerified, WorktreeRemoved | Cancelled)
                | (WorktreeRemoved, BaseReleased)
                | (BaseReleased, Complete)
        )
    }

    /// Whether the removal needs no further work: it completed, or it was
    /// cancelled before anything was removed.
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Complete | Self::Cancelled)
    }
}

impl MoveWorktreePhase {
    /// Return whether a move journal may atomically advance to `next`.
    pub fn can_transition_to(self, next: Self) -> bool {
        use MoveWorktreePhase::{
            AddJournalUpdated, Cancelled, Complete, IntentRecorded, WorktreeMoved,
        };

        matches!(
            (self, next),
            (IntentRecorded, WorktreeMoved | Cancelled)
                | (WorktreeMoved, AddJournalUpdated)
                | (AddJournalUpdated, Complete)
        )
    }

    /// Whether the move needs no further work: it completed, or it was
    /// cancelled before anything moved.
    pub fn is_finished(self) -> bool {
        matches!(self, Self::Complete | Self::Cancelled)
    }
}

impl PruneWorktreesPhase {
    /// Return whether a prune journal may atomically advance to `next`.
    pub fn can_transition_to(self, next: Self) -> bool {
        use PruneWorktreesPhase::{Complete, GitMetadataPruned, IntentRecorded};

        matches!(
            (self, next),
            (IntentRecorded, GitMetadataPruned) | (GitMetadataPruned, Complete)
        )
    }
}

impl AddWorktreePhase {
    /// Return whether a journal may atomically advance to `next`.
    pub fn can_transition_to(self, next: Self) -> bool {
        use AddWorktreePhase::{
            Active, BaseReady, CleanVerified, GitMetadataCreated, GitPointerRestored,
            IndexSynchronized, IntentRecorded, RollbackPending, RolledBack, ViewCreated,
        };

        matches!(
            (self, next),
            (IntentRecorded, GitMetadataCreated)
                | (GitMetadataCreated, BaseReady)
                | (BaseReady, ViewCreated)
                | (ViewCreated, GitPointerRestored)
                | (GitPointerRestored, IndexSynchronized)
                | (IndexSynchronized, CleanVerified)
                | (CleanVerified, Active)
                | (RollbackPending, RolledBack)
        ) || (!matches!(self, Active | RolledBack | RollbackPending) && next == RollbackPending)
    }
}

/// In-memory representation required of a future on-disk operation journal.
///
/// Persistence is intentionally not implemented before Milestone 2 has a real
/// mutation to recover. `PathBuf` keeps platform-native path representation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddWorktreeJournal {
    pub format_version: u16,
    pub operation_id: String,
    pub destination: PathBuf,
    pub phase: AddWorktreePhase,
}

impl AddWorktreeJournal {
    pub const CURRENT_FORMAT_VERSION: u16 = 1;

    pub fn new(operation_id: impl Into<String>, destination: PathBuf) -> Self {
        Self {
            format_version: Self::CURRENT_FORMAT_VERSION,
            operation_id: operation_id.into(),
            destination,
            phase: AddWorktreePhase::IntentRecorded,
        }
    }

    pub fn transition(&mut self, next: AddWorktreePhase) -> Result<(), JournalTransitionError> {
        if !self.phase.can_transition_to(next) {
            return Err(JournalTransitionError {
                current: self.phase,
                requested: next,
            });
        }
        self.phase = next;
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid add-worktree journal transition from {current:?} to {requested:?}")]
pub struct JournalTransitionError {
    pub current: AddWorktreePhase,
    pub requested: AddWorktreePhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid remove-worktree journal transition from {current:?} to {requested:?}")]
pub struct RemoveJournalTransitionError {
    pub current: RemoveWorktreePhase,
    pub requested: RemoveWorktreePhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid move-worktree journal transition from {current:?} to {requested:?}")]
pub struct MoveJournalTransitionError {
    pub current: MoveWorktreePhase,
    pub requested: MoveWorktreePhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid prune-worktrees journal transition from {current:?} to {requested:?}")]
pub struct PruneJournalTransitionError {
    pub current: PruneWorktreesPhase,
    pub requested: PruneWorktreesPhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
#[error("invalid compact-worktree journal transition from {current:?} to {requested:?}")]
pub struct CompactJournalTransitionError {
    pub current: CompactWorktreePhase,
    pub requested: CompactWorktreePhase,
}

/// Inspect a repository and the volume containing `path` without changing
/// Git or filesystem state.
pub fn doctor(path: &Path) -> DoctorReport {
    doctor_inner(path, path, false)
}

/// Inspect a repository and a possibly different proposed destination,
/// judging that destination exactly as `worktree add` would.
pub fn doctor_for_destination(repository_path: &Path, destination: &Path) -> DoctorReport {
    doctor_inner(repository_path, destination, true)
}

fn doctor_inner(repository_path: &Path, destination: &Path, explicit: bool) -> DoctorReport {
    let git = Git::default();
    let git_check = match git.detect() {
        Ok(info) if info.meets_minimum_version() => Diagnostic::success(info),
        // Report the version that was found next to the reason it is refused.
        Ok(info) => Diagnostic {
            available: false,
            error: Some(format!(
                "Riftri requires Git {} or later, but {} reports `{}`",
                riftri_git::MINIMUM_GIT_VERSION_TEXT,
                info.command.display(),
                info.version
            )),
            value: Some(info),
        },
        Err(error) => Diagnostic::failure(error.to_string()),
    };
    // `doctor` is the only consumer of working-tree cleanliness, so it is the
    // only caller that pays for the `git status` traversal behind it.
    let repository_check = match git.inspect_repository_for_report(repository_path) {
        Ok(info) => Diagnostic::success(info),
        Err(error) => Diagnostic::failure(error.to_string()),
    };
    let repository_enabled = repository_check
        .value
        .as_ref()
        .filter(|repository| repository.root.is_some())
        .map(|repository| {
            git.local_config_bool(
                &repository.identity.common_git_dir,
                activation::ENABLED_CONFIG_KEY,
            )
            .ok()
            .flatten()
            .unwrap_or(false)
        });
    let repository_compatibility = match repository_check.value.as_ref() {
        Some(repository) => match worktree::git_command_root(repository) {
            Some(root) if repository.head_commit.is_some() => {
                // The checks above already ran `git --version` and resolved
                // HEAD's commit and tree; judging that same HEAD with them
                // also keeps the report about one commit.
                let head = repository
                    .head_commit
                    .clone()
                    .zip(repository.head_tree.clone())
                    .map(|(commit, tree)| riftri_git::ResolvedRevision { commit, tree });
                match worktree::inspect_head_compatibility(
                    &git,
                    git_check.value.as_ref(),
                    root,
                    &repository.identity.common_git_dir,
                    head,
                ) {
                    Ok(report) => Diagnostic::success(report),
                    Err(error) => Diagnostic::failure(error.to_string()),
                }
            }
            Some(_) => Diagnostic::failure("repository HEAD is unborn; commit a tree first"),
            None => Diagnostic::failure("Git did not report a repository directory"),
        },
        None => Diagnostic::failure("repository inspection did not succeed"),
    };
    let destination_readiness = destination_readiness(
        destination,
        explicit,
        repository_enabled,
        &git_check,
        &repository_check,
        &repository_compatibility,
    );
    let cow_backend_active = destination_readiness.copy_on_write;
    let storage_capabilities = probe_backends(destination);

    DoctorReport {
        project_stage: "native-cow-with-repository-activation",
        operating_system: std::env::consts::OS,
        architecture: std::env::consts::ARCH,
        cow_backend_active,
        repository_enabled,
        git_shim_active: std::env::var_os(SHIM_ACTIVE_ENV).is_some(),
        git: git_check,
        repository: repository_check,
        repository_compatibility,
        destination_readiness,
        storage_capabilities,
    }
}

fn destination_readiness(
    destination: &Path,
    explicit: bool,
    repository_enabled: Option<bool>,
    git: &Diagnostic<GitInfo>,
    repository: &Diagnostic<RepositoryInfo>,
    compatibility: &Diagnostic<RepositoryCompatibilityReport>,
) -> DestinationReadiness {
    let backend = worktree::destination_backend_readiness(destination);
    let selected_backend = backend.as_ref().ok().map(|selection| selection.kind);
    let mut blockers = Vec::new();

    if let Some(error) = &git.error {
        blockers.push(DestinationReadinessBlocker {
            kind: "git",
            explanation: error.clone(),
            remedy: format!(
                "Install Git {} or later and ensure the real `git` executable is available on PATH.",
                riftri_git::MINIMUM_GIT_VERSION_TEXT
            ),
        });
    }

    if let Some(error) = &repository.error {
        blockers.push(DestinationReadinessBlocker {
            kind: "repository",
            explanation: error.clone(),
            remedy: "Run `riftri doctor` from an existing non-bare Git worktree.".to_owned(),
        });
    }

    match repository_enabled {
        Some(false) => blockers.push(DestinationReadinessBlocker {
            kind: "repository-activation",
            explanation: "transparent Git interception is disabled for this repository; explicit `riftri worktree add` does not need it".to_owned(),
            remedy: "Only ordinary `git worktree add` needs this: run `riftri enable` from this repository; activation remains opt-in one repository at a time."
                .to_owned(),
        }),
        // A bare repository offers no transparent interception, but explicit
        // `riftri worktree add` works there, so enablement blocks nothing.
        None if repository.error.is_none()
            && !repository.value.as_ref().is_some_and(|info| info.is_bare) =>
        {
            blockers.push(DestinationReadinessBlocker {
            kind: "repository-activation",
            explanation: "repository-local activation could not be determined".to_owned(),
            remedy: "Run `riftri enable` from an existing non-bare Git worktree.".to_owned(),
        })
        }
        Some(true) | None => {}
    }

    match &compatibility.value {
        Some(report) => {
            blockers.extend(report.blockers.iter().map(|blocker| DestinationReadinessBlocker {
                kind: blocker.kind.as_str(),
                explanation: blocker.explanation.clone(),
                remedy: compatibility_remedy(blocker.kind).to_owned(),
            }));
        }
        None => blockers.push(DestinationReadinessBlocker {
            kind: "checkout-compatibility",
            explanation: compatibility
                .error
                .clone()
                .unwrap_or_else(|| "checkout compatibility could not be established".to_owned()),
            remedy: "Resolve the repository diagnostic, then rerun `riftri doctor --destination <path>`."
                .to_owned(),
        }),
    }

    if let Err(error) = &backend {
        blockers.push(DestinationReadinessBlocker {
            kind: "storage-backend",
            explanation: error.to_string(),
            remedy: storage_remedy(&error.to_string()).to_owned(),
        });
    }

    // Missing leading directories are not a blocker: `worktree add` creates
    // them as `git worktree add` does (#423). What remains is a path Git
    // could not create either — an existing ancestor that is a file, say.
    match worktree::planned_destination_parent(destination) {
        Err(error) => blockers.push(DestinationReadinessBlocker {
            kind: "destination-parent",
            explanation: error.to_string(),
            remedy: "Choose a destination whose existing ancestors are all accessible directories, then rerun `riftri doctor --destination <path>`."
                .to_owned(),
        }),
        // Without `--destination`, `doctor` only probes the repository's own
        // volume; the path is not a proposed destination.
        Ok(parent) if explicit => {
            if let Err(error) = worktree::validate_new_add_destination(destination) {
                blockers.push(DestinationReadinessBlocker {
                    kind: "destination",
                    explanation: error.to_string(),
                    remedy: "Choose a path that does not exist yet, or an existing empty directory, then rerun `riftri doctor --destination <path>`."
                        .to_owned(),
                });
            }
            // Git creates the destination and any missing parents inside the
            // nearest existing directory, so that one must be writable.
            #[cfg(not(unix))]
            let _ = parent;
            #[cfg(unix)]
            if let Some(existing) = parent.ancestors().find(|ancestor| ancestor.is_dir())
                && rustix::fs::access(existing, rustix::fs::Access::WRITE_OK).is_err()
            {
                blockers.push(DestinationReadinessBlocker {
                    kind: "destination-parent",
                    explanation: format!(
                        "{} is not writable, so Git cannot create the worktree inside it",
                        existing.display()
                    ),
                    remedy: "Choose a destination inside a directory you can write to, then rerun `riftri doctor --destination <path>`."
                        .to_owned(),
                });
            }
        }
        Ok(_) => {}
    }

    let only_activation_blocks = !blockers.is_empty()
        && blockers
            .iter()
            .all(|blocker| blocker.kind == "repository-activation");
    let status = if blockers.is_empty() {
        DestinationReadinessStatus::Ready
    } else if only_activation_blocks {
        DestinationReadinessStatus::NeedsActivation
    } else {
        DestinationReadinessStatus::Blocked
    };
    let overlayfs_helper = match backend.as_ref() {
        Ok(selection) if selection.kind == BackendKind::OverlayFs => {
            if selection.overlayfs_helper_required {
                OverlayFsHelperReadiness::Ready
            } else {
                OverlayFsHelperReadiness::NotRequired
            }
        }
        Err(error) if error.to_string().contains("helper") => OverlayFsHelperReadiness::Unavailable,
        Ok(_) | Err(_) => OverlayFsHelperReadiness::NotApplicable,
    };
    let repository_root = repository
        .value
        .as_ref()
        .and_then(|info| worktree::git_command_root(info));
    let next_command = match status {
        DestinationReadinessStatus::Ready => repository_root.and_then(|root| {
            let destination = shell::shell_quoted_path(destination)?;
            let repository = shell::shell_quoted_path(root)?;
            Some(format!(
                "riftri worktree add {destination} --detach HEAD --repository {repository}"
            ))
        }),
        DestinationReadinessStatus::NeedsActivation => repository_root
            .and_then(shell::shell_quoted_path)
            .map(|repository| format!("riftri enable {repository}"))
            .or_else(|| Some("riftri enable".to_owned())),
        DestinationReadinessStatus::Blocked
            if overlayfs_helper == OverlayFsHelperReadiness::Unavailable =>
        {
            Some("sudo riftri overlayfs install-helper".to_owned())
        }
        DestinationReadinessStatus::Blocked => None,
    };

    DestinationReadiness {
        destination: destination.to_path_buf(),
        status,
        backend: selected_backend,
        copy_on_write: selected_backend.is_some(),
        overlayfs_helper,
        blockers,
        next_command,
    }
}

fn quote_shell_argument(value: &str) -> String {
    let escaped = if cfg!(windows) {
        value.replace('\'', "''")
    } else {
        value.replace('\'', "'\"'\"'")
    };
    format!("'{escaped}'")
}

fn compatibility_remedy(kind: RepositoryCompatibilityBlockerKind) -> &'static str {
    match kind {
        RepositoryCompatibilityBlockerKind::InTreeAttributes => {
            "Use only Riftri's documented deterministic `text`, `eol`, and `binary` attributes plus checkout-neutral `diff` and `merge` drivers and `linguist-*` and `whitespace` metadata, or use ordinary Git for this worktree."
        }
        RepositoryCompatibilityBlockerKind::EffectiveAttributes => {
            "Remove the external attributes or custom filters that change checkout of tracked paths, or use ordinary Git for this worktree."
        }
        RepositoryCompatibilityBlockerKind::GitLfs => {
            "Install Git LFS, restore its standard filter configuration, and fetch the reported local object, or use ordinary Git for this worktree."
        }
        RepositoryCompatibilityBlockerKind::Submodules => {
            "Use ordinary Git for this worktree until Riftri supports submodules."
        }
        RepositoryCompatibilityBlockerKind::SparseCheckout => {
            "Disable sparse checkout for this repository, or use ordinary Git for this worktree."
        }
        RepositoryCompatibilityBlockerKind::CheckoutConfiguration => {
            "Restore a supported checkout configuration shown by the diagnostic, or use ordinary Git for this worktree."
        }
    }
}

fn storage_remedy(error: &str) -> &'static str {
    #[cfg(target_os = "linux")]
    if error.contains("helper") {
        return "Install and validate the narrow helper with `sudo riftri overlayfs install-helper`, then rerun doctor.";
    }
    #[cfg(target_os = "macos")]
    {
        let _ = error;
        "Choose a writable APFS destination and rerun `riftri doctor --destination <path>`."
    }
    #[cfg(target_os = "linux")]
    {
        "Choose writable Btrfs, reflink-enabled XFS, or a usable OverlayFS destination and rerun doctor."
    }
    #[cfg(target_os = "windows")]
    {
        let _ = error;
        "Choose a writable ReFS destination and rerun `riftri doctor --destination <path>`."
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        let _ = error;
        "No optimized storage backend is available on this platform."
    }
}

/// Probe storage backends for a concrete destination path.
pub fn backends(destination: &Path) -> Vec<BackendCapability> {
    probe_backends(destination)
}

// The OverlayFS helper adds Linux-only blockers and commands to the verdict.
#[cfg(all(test, unix, not(target_os = "linux")))]
#[path = "lib_hegel_tests.rs"]
mod hegel_tests;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use riftri_git::{ObjectId, RepositoryIdentity};
    use riftri_storage::VolumeIdentity;

    use super::{
        AddWorktreeJournal, AddWorktreePhase, BaseKey, CheckoutProfile, CheckoutProfileInput,
        CompactWorktreePhase, MoveWorktreePhase, PruneWorktreesPhase, RemoveWorktreePhase,
        WorktreeError,
    };

    #[cfg(unix)]
    fn storage_full_io_error() -> std::io::Error {
        std::io::Error::from_raw_os_error(libc::ENOSPC)
    }

    #[cfg(target_os = "windows")]
    fn storage_full_io_error() -> std::io::Error {
        std::io::Error::from_raw_os_error(windows_sys::Win32::Foundation::ERROR_DISK_FULL as i32)
    }

    #[cfg(any(unix, target_os = "windows"))]
    #[test]
    fn storage_full_detection_reaches_both_sides_of_a_failed_rollback() {
        let error = WorktreeError::OperationAndRollback {
            operation: Box::new(WorktreeError::InvalidRequest(
                "operation failed for another reason".to_owned(),
            )),
            rollback: Box::new(WorktreeError::Io {
                operation: "flush rollback journal",
                path: PathBuf::from("state/operations/add.json"),
                source: storage_full_io_error(),
            }),
        };

        assert!(super::is_storage_full(&error));
    }

    #[cfg(unix)]
    #[test]
    fn doctor_keeps_activation_guidance_for_non_utf8_repositories() {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        use super::{Diagnostic, GitInfo, RepositoryCompatibilityReport, RepositoryInfo};

        let destination = tempfile::tempdir().unwrap();
        let root = PathBuf::from(OsStr::from_bytes(b"/repo-\xff"));
        let object = ObjectId::parse("0123456789abcdef0123456789abcdef01234567").unwrap();
        let readiness = super::destination_readiness(
            destination.path(),
            true,
            Some(false),
            &Diagnostic::success(GitInfo {
                command: PathBuf::from("git"),
                version: "git version 2.50.0".to_owned(),
            }),
            &Diagnostic::success(RepositoryInfo {
                identity: RepositoryIdentity {
                    common_git_dir: root.join(".git"),
                },
                root: Some(root),
                is_bare: false,
                head_commit: Some(object.clone()),
                head_tree: Some(object.clone()),
                clean: Some(true),
            }),
            &Diagnostic::success(RepositoryCompatibilityReport {
                commit: object.clone(),
                tree: object,
                compatible: true,
                blockers: Vec::new(),
            }),
        );
        if readiness.backend.is_some() {
            assert_eq!(
                readiness.status,
                super::DestinationReadinessStatus::NeedsActivation
            );
            assert_eq!(readiness.next_command.as_deref(), Some("riftri enable"));
        }
    }

    #[test]
    fn checkout_profiles_are_canonical() {
        let first = CheckoutProfile::new(vec![
            CheckoutProfileInput {
                key: b"core.autocrlf".to_vec(),
                value: b"false".to_vec(),
            },
            CheckoutProfileInput {
                key: b"filter.lfs.smudge".to_vec(),
                value: b"git-lfs smudge -- %f".to_vec(),
            },
        ]);
        let second = CheckoutProfile::new(first.inputs.iter().cloned().rev().collect());

        assert_eq!(first, second);
    }

    #[test]
    fn base_keys_are_volume_specific() {
        let template = BaseKey {
            repository: RepositoryIdentity {
                common_git_dir: PathBuf::from("/repo/.git"),
            },
            tree: ObjectId::parse("0123456789abcdef0123456789abcdef01234567").expect("object ID"),
            checkout_profile: CheckoutProfile::new(Vec::new()),
            volume: VolumeIdentity {
                device_id: 1,
                filesystem: "apfs".to_owned(),
            },
        };
        let mut other_volume = template.clone();
        other_volume.volume.device_id = 2;

        assert_ne!(template, other_volume);
    }

    #[test]
    fn journal_accepts_the_happy_path() {
        let mut journal = AddWorktreeJournal::new("operation-1", PathBuf::from("/worktree"));
        for phase in [
            AddWorktreePhase::GitMetadataCreated,
            AddWorktreePhase::BaseReady,
            AddWorktreePhase::ViewCreated,
            AddWorktreePhase::GitPointerRestored,
            AddWorktreePhase::IndexSynchronized,
            AddWorktreePhase::CleanVerified,
            AddWorktreePhase::Active,
        ] {
            journal.transition(phase).expect("valid transition");
        }

        assert_eq!(journal.phase, AddWorktreePhase::Active);
    }

    #[test]
    fn journal_can_roll_back_every_incomplete_phase() {
        for phase in [
            AddWorktreePhase::IntentRecorded,
            AddWorktreePhase::GitMetadataCreated,
            AddWorktreePhase::BaseReady,
            AddWorktreePhase::ViewCreated,
            AddWorktreePhase::GitPointerRestored,
            AddWorktreePhase::IndexSynchronized,
            AddWorktreePhase::CleanVerified,
        ] {
            assert!(phase.can_transition_to(AddWorktreePhase::RollbackPending));
        }
        assert!(!AddWorktreePhase::Active.can_transition_to(AddWorktreePhase::RollbackPending));
    }

    #[test]
    fn removal_journal_accepts_only_the_forward_transaction() {
        assert!(
            RemoveWorktreePhase::IntentRecorded
                .can_transition_to(RemoveWorktreePhase::CleanVerified)
        );
        assert!(
            RemoveWorktreePhase::CleanVerified
                .can_transition_to(RemoveWorktreePhase::WorktreeRemoved)
        );
        assert!(
            RemoveWorktreePhase::WorktreeRemoved
                .can_transition_to(RemoveWorktreePhase::BaseReleased)
        );
        assert!(RemoveWorktreePhase::BaseReleased.can_transition_to(RemoveWorktreePhase::Complete));
        assert!(
            !RemoveWorktreePhase::Complete.can_transition_to(RemoveWorktreePhase::IntentRecorded)
        );
    }

    #[test]
    fn move_and_prune_journals_accept_only_forward_transactions() {
        assert!(
            MoveWorktreePhase::IntentRecorded.can_transition_to(MoveWorktreePhase::WorktreeMoved)
        );
        assert!(
            MoveWorktreePhase::WorktreeMoved
                .can_transition_to(MoveWorktreePhase::AddJournalUpdated)
        );
        assert!(
            MoveWorktreePhase::AddJournalUpdated.can_transition_to(MoveWorktreePhase::Complete)
        );
        assert!(!MoveWorktreePhase::Complete.can_transition_to(MoveWorktreePhase::IntentRecorded));
        assert!(
            RemoveWorktreePhase::CleanVerified.can_transition_to(RemoveWorktreePhase::Cancelled)
        );
        assert!(
            !RemoveWorktreePhase::WorktreeRemoved.can_transition_to(RemoveWorktreePhase::Cancelled)
        );
        assert!(
            !RemoveWorktreePhase::Cancelled.can_transition_to(RemoveWorktreePhase::WorktreeRemoved)
        );
        assert!(MoveWorktreePhase::IntentRecorded.can_transition_to(MoveWorktreePhase::Cancelled));
        assert!(!MoveWorktreePhase::WorktreeMoved.can_transition_to(MoveWorktreePhase::Cancelled));
        assert!(!MoveWorktreePhase::Cancelled.can_transition_to(MoveWorktreePhase::WorktreeMoved));
        assert!(
            PruneWorktreesPhase::IntentRecorded
                .can_transition_to(PruneWorktreesPhase::GitMetadataPruned)
        );
        assert!(
            PruneWorktreesPhase::GitMetadataPruned.can_transition_to(PruneWorktreesPhase::Complete)
        );
        assert!(
            !PruneWorktreesPhase::Complete.can_transition_to(PruneWorktreesPhase::IntentRecorded)
        );
    }

    #[test]
    fn compaction_journal_accepts_completion_and_safe_cancellation_paths() {
        assert!(
            CompactWorktreePhase::IntentRecorded
                .can_transition_to(CompactWorktreePhase::ReplacementReady)
        );
        assert!(
            CompactWorktreePhase::ReplacementReady
                .can_transition_to(CompactWorktreePhase::ReplacementActivated)
        );
        assert!(
            CompactWorktreePhase::ReplacementActivated
                .can_transition_to(CompactWorktreePhase::AddJournalUpdated)
        );
        assert!(
            CompactWorktreePhase::AddJournalUpdated
                .can_transition_to(CompactWorktreePhase::Complete)
        );
        assert!(
            CompactWorktreePhase::IntentRecorded.can_transition_to(CompactWorktreePhase::Cancelled)
        );
        assert!(
            CompactWorktreePhase::ReplacementReady
                .can_transition_to(CompactWorktreePhase::Cancelled)
        );
        assert!(
            !CompactWorktreePhase::ReplacementActivated
                .can_transition_to(CompactWorktreePhase::Cancelled)
        );
    }
}
