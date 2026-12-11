#![cfg(any(
    target_os = "macos",
    all(
        feature = "native-cow-integration",
        any(target_os = "linux", target_os = "windows")
    )
))]

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use riftri_core::{
    AddWorktreeRequest, CompactWorktreeRequest, WorktreeMode, add_worktree, compact_worktree,
};

use crate::support::writable_tempdir as tempdir;

fn git(path: &Path, arguments: &[&str]) -> String {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(path)
        .output()
        .expect("run Git fixture command");
    assert!(
        output.status.success(),
        "git {arguments:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// A repository with root files plus `a/`, `b/`, and `crates/riftri-core/`
/// directories, committed once.
fn sparse_fixture_repository(root: &Path) -> PathBuf {
    let repository = root.join("repository");
    fs::create_dir(&repository).expect("create repository");
    git(&repository, &["init", "--quiet"]);
    git(&repository, &["config", "user.name", "Riftri Tests"]);
    git(
        &repository,
        &["config", "user.email", "riftri@example.invalid"],
    );
    git(&repository, &["config", "core.autocrlf", "false"]);
    fs::write(repository.join("root.txt"), "root\n").expect("write root file");
    for directory in ["a/nested", "b", "crates/riftri-core", "crates/riftri-cli"] {
        fs::create_dir_all(repository.join(directory)).expect("create fixture directory");
    }
    fs::write(repository.join("a/file.txt"), "a\n").expect("write a file");
    fs::write(repository.join("a/nested/deep.txt"), "deep\n").expect("write nested file");
    fs::write(repository.join("b/file.txt"), "b\n").expect("write b file");
    fs::write(repository.join("crates/riftri-core/lib.rs"), "// core\n").expect("write core file");
    fs::write(repository.join("crates/riftri-cli/main.rs"), "// cli\n").expect("write cli file");
    git(&repository, &["add", "-A"]);
    git(&repository, &["commit", "--quiet", "-m", "initial"]);
    repository
}

fn add(
    repository: &Path,
    destination: &Path,
    state: &Path,
    branch: &str,
    sparse: &[&str],
) -> Result<riftri_core::AddWorktreeResult, riftri_core::WorktreeError> {
    add_worktree(AddWorktreeRequest {
        repository: repository.to_path_buf(),
        destination: destination.to_path_buf(),
        revision: OsString::from("HEAD"),
        mode: WorktreeMode::NewBranch(OsString::from(branch)),
        state_dir: Some(state.to_path_buf()),
        sparse_directories: sparse.iter().map(|dir| (*dir).to_owned()).collect(),
    })
}

fn assert_clean(worktree: &Path) {
    assert!(
        git(
            worktree,
            &["status", "--porcelain=v1", "--untracked-files=all"]
        )
        .is_empty(),
        "worktree {} is not clean",
        worktree.display()
    );
}

#[test]
fn creates_a_clean_sparse_cone_view_with_real_git_semantics() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    let state = fixture.path().join("state");
    let destination = fixture.path().join("sparse-a");

    let result = add(
        &repository,
        &destination,
        &state,
        "feature/sparse-a",
        &["a"],
    )
    .expect("create sparse worktree");
    assert!(!result.reused_base);

    // The cone contains all repository-root files plus everything under `a`.
    assert!(destination.join("root.txt").is_file());
    assert!(destination.join("a/file.txt").is_file());
    assert!(destination.join("a/nested/deep.txt").is_file());
    assert!(!destination.join("b").exists());
    assert!(!destination.join("crates").exists());

    // The immutable base holds exactly the same sparse shape.
    assert!(result.base_path.join("root.txt").is_file());
    assert!(result.base_path.join("a/file.txt").is_file());
    assert!(!result.base_path.join("b").exists());
    assert!(!result.base_path.join("crates").exists());

    // Real Git sparse-checkout state: clean status, cone directory list, and
    // skip-worktree bits on every out-of-cone index entry.
    assert_clean(&destination);
    assert_eq!(git(&destination, &["sparse-checkout", "list"]), "a\n");
    let tags = git(&destination, &["ls-files", "-t"]);
    assert!(tags.contains("S b/file.txt"), "{tags}");
    assert!(tags.contains("S crates/riftri-cli/main.rs"), "{tags}");
    assert!(tags.contains("S crates/riftri-core/lib.rs"), "{tags}");
    assert!(tags.contains("H a/file.txt"), "{tags}");
    assert!(tags.contains("H root.txt"), "{tags}");

    // The sparse configuration is scoped to the linked worktree. The main
    // worktree keeps ordinary full-checkout Git configuration and stays clean.
    let main_config = Command::new("git")
        .args(["config", "--local", "core.sparsecheckout"])
        .current_dir(&repository)
        .output()
        .expect("read main worktree config");
    assert!(!main_config.status.success());
    assert_clean(&repository);

    // A pristine sparse view compacts, and the rebuilt view resolves to the
    // very base it already had. The sparse configuration keys are deliberately
    // left out of the checkout profile: they are worktree-scoped, so hashing
    // them would put the add (run from the repository root) and the compaction
    // (run against the worktree) in different base buckets and allocate a
    // second base for identical content.
    let compaction = riftri_core::compact_worktree(riftri_core::CompactWorktreeRequest {
        repository: repository.clone(),
        destination: destination.clone(),
        state_dir: Some(state.clone()),
    })
    .expect("a pristine sparse view must be compactable");
    assert_eq!(compaction.base_path, result.base_path);
    assert_eq!(compaction.old_base_path, result.base_path);
    assert!(compaction.reused_base);
    assert_clean(&destination);
    assert_eq!(git(&destination, &["sparse-checkout", "list"]), "a\n");
    assert!(!destination.join("b").exists());
    riftri_core::remove_worktree(riftri_core::RemoveWorktreeRequest {
        repository: repository.clone(),
        destination: destination.clone(),
        state_dir: Some(state),
    })
    .expect("cleanly remove sparse worktree");
    assert!(!destination.exists());
}

#[test]
fn sparse_views_share_one_base_and_keep_private_writes_isolated() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    let state = fixture.path().join("state");
    let first = fixture.path().join("first");
    let second = fixture.path().join("second");

    let first_result = add(&repository, &first, &state, "feature/first", &["a"])
        .expect("create first sparse worktree");
    // The same selection written differently canonicalizes to the same
    // profile: trailing slash, duplicate, and a nested cone already covered
    // by its ancestor.
    let second_result = add(
        &repository,
        &second,
        &state,
        "feature/second",
        &["a/", "a", "a/nested"],
    )
    .expect("create second sparse worktree");
    assert!(!first_result.reused_base);
    assert!(second_result.reused_base);
    assert_eq!(first_result.base_path, second_result.base_path);

    fs::write(first.join("a/file.txt"), "private change\n").expect("edit first view");
    assert_eq!(
        fs::read_to_string(second.join("a/file.txt")).expect("read second view"),
        "a\n"
    );
    assert_eq!(
        fs::read_to_string(first_result.base_path.join("a/file.txt")).expect("read base"),
        "a\n"
    );
    assert!(!git(&first, &["status", "--porcelain=v1"]).is_empty());
    assert_clean(&second);
}

#[test]
fn distinct_sparse_selections_at_one_commit_never_share_a_base() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    let state = fixture.path().join("state");

    let full_before = add(
        &repository,
        &fixture.path().join("full-before"),
        &state,
        "feature/full-before",
        &[],
    )
    .expect("create full worktree before sparse views");
    let sparse_a = add(
        &repository,
        &fixture.path().join("sparse-a"),
        &state,
        "feature/sparse-a",
        &["a"],
    )
    .expect("create sparse view of a");
    let sparse_b = add(
        &repository,
        &fixture.path().join("sparse-b"),
        &state,
        "feature/sparse-b",
        &["b"],
    )
    .expect("create sparse view of b");
    let full_after = add(
        &repository,
        &fixture.path().join("full-after"),
        &state,
        "feature/full-after",
        &[],
    )
    .expect("create full worktree after sparse views");

    // Same commit, three distinct materialization profiles, three bases.
    assert_eq!(sparse_a.tree, sparse_b.tree);
    assert_eq!(sparse_a.tree, full_before.tree);
    assert_ne!(sparse_a.base_path, sparse_b.base_path);
    assert_ne!(sparse_a.base_path, full_before.base_path);
    assert_ne!(sparse_b.base_path, full_before.base_path);

    // Full behavior is unchanged: the second full view reuses the original
    // full base even though sparse views were created in between.
    assert!(!full_before.reused_base);
    assert!(full_after.reused_base);
    assert_eq!(full_before.base_path, full_after.base_path);

    let sparse_a_path = fixture.path().join("sparse-a");
    let sparse_b_path = fixture.path().join("sparse-b");
    let full_path = fixture.path().join("full-after");
    assert!(sparse_a_path.join("a/file.txt").is_file());
    assert!(!sparse_a_path.join("b").exists());
    assert!(sparse_b_path.join("b/file.txt").is_file());
    assert!(!sparse_b_path.join("a").exists());
    assert!(full_path.join("a/file.txt").is_file());
    assert!(full_path.join("b/file.txt").is_file());
    assert!(full_path.join("crates/riftri-cli/main.rs").is_file());
    for worktree in [&sparse_a_path, &sparse_b_path, &full_path] {
        assert_clean(worktree);
    }
}

#[test]
fn ordinary_git_can_change_sparse_selection_without_changing_cached_bases() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    let state = fixture.path().join("state");
    let first = fixture.path().join("first");
    let peer = fixture.path().join("peer");
    let original = add(&repository, &first, &state, "feature/first", &["a"]).unwrap();
    let peer_result = add(&repository, &peer, &state, "feature/peer", &["a"]).unwrap();
    assert_eq!(original.base_path, peer_result.base_path);

    // Git owns later profile changes. Newly included files are ordinary Git
    // checkouts; changing the view never rewrites its immutable creation base.
    git(&first, &["sparse-checkout", "set", "--cone", "b"]);
    assert!(!first.join("a").exists());
    assert!(first.join("b/file.txt").exists());
    assert!(git(&first, &["ls-files", "-t"]).contains("S a/file.txt"));
    assert_clean(&first);
    assert_clean(&peer);
    assert!(peer.join("a/file.txt").exists());
    assert!(!peer.join("b").exists());
    assert!(original.base_path.join("a/file.txt").exists());
    assert!(!original.base_path.join("b").exists());

    fs::write(first.join("b/file.txt"), "private after selection change\n").unwrap();
    let request = riftri_core::RemoveWorktreeRequest {
        repository: repository.clone(),
        destination: first.clone(),
        state_dir: Some(state.clone()),
    };
    assert!(riftri_core::remove_worktree(request.clone()).is_err());
    assert_eq!(
        fs::read_to_string(first.join("b/file.txt")).unwrap(),
        "private after selection change\n"
    );
    git(&first, &["restore", "--", "b/file.txt"]);
    git(&first, &["sparse-checkout", "disable"]);
    assert!(first.join("a/file.txt").exists());
    assert!(first.join("crates/riftri-cli/main.rs").exists());
    assert_clean(&first);
    assert_clean(&peer);
    riftri_core::remove_worktree(request).expect("remove expanded clean view");

    let next = fixture.path().join("next");
    let reused = add(&repository, &next, &state, "feature/next", &["a"]).unwrap();
    assert!(reused.reused_base);
    assert_eq!(reused.base_path, original.base_path);
    assert!(!next.join("b").exists());
    assert_clean(&next);
}

#[test]
fn refuses_unsupported_sparse_requests_before_creating_state() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());

    let unsupported = [
        ("/a", "absolute"),
        ("a/*", "pattern"),
        ("a?", "pattern"),
        ("!a", "negated"),
        ("", "empty"),
        ("a//nested", "component"),
        ("./a", "component"),
        ("../repository", "component"),
        (".git", "administrative"),
        ("b\\c", "pattern"),
        ("missing-directory", "does not exist"),
        ("root.txt", "is a file"),
    ];
    for (index, (directory, expectation)) in unsupported.into_iter().enumerate() {
        let destination = fixture.path().join(format!("refused-{index}"));
        let state = fixture.path().join(format!("state-{index}"));
        let error = add(
            &repository,
            &destination,
            &state,
            &format!("feature/refused-{index}"),
            &[directory],
        )
        .expect_err("unsupported sparse request must fail closed");
        // Refusals happen before any durable state, Git metadata, or
        // destination directory exists, and never fall back to a full tree.
        assert!(
            !destination.exists(),
            "{directory:?} ({expectation}) created a destination"
        );
        assert!(
            !state.exists(),
            "{directory:?} ({expectation}) created lifecycle state: {error}"
        );
        let branch = Command::new("git")
            .args(["show-ref", "--verify", "--quiet"])
            .arg(format!("refs/heads/feature/refused-{index}"))
            .current_dir(&repository)
            .status()
            .expect("check branch");
        assert!(
            !branch.success(),
            "{directory:?} ({expectation}) created a branch"
        );
    }
}

#[test]
fn refuses_repository_configured_sparse_checkout_before_creating_state() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    git(&repository, &["config", "core.sparseCheckout", "true"]);

    for sparse in [&["a"][..], &[][..]] {
        let destination = fixture.path().join("configured");
        let state = fixture.path().join("state");
        let error = add(
            &repository,
            &destination,
            &state,
            "feature/configured",
            sparse,
        )
        .expect_err("repository-configured sparse checkout must be refused");
        assert!(
            error.to_string().contains("core.sparsecheckout"),
            "unexpected diagnostic: {error}"
        );
        assert!(!destination.exists());
        assert!(!state.exists());
    }
}

// `git worktree add` copies the current worktree's sparse cone into the new
// worktree, so an add issued from inside a sparse worktree is sparse with no
// sparse argument anywhere. Riftri must reproduce that rather than refuse it:
// it sets core.sparseCheckout in the worktrees it creates, so refusing left
// every Riftri sparse worktree a dead end where no further add could be made,
// rejected for configuration Riftri itself had written.
#[test]
fn an_add_from_inside_a_sparse_worktree_inherits_its_cone() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    let state = fixture.path().join("state");
    let sparse = fixture.path().join("sparse");
    add(&repository, &sparse, &state, "feature/sparse", &["a"]).expect("create sparse worktree");

    // No sparse argument: the cone comes from the worktree the add runs in.
    let inherited = fixture.path().join("inherited");
    let result = add(&sparse, &inherited, &state, "feature/inherited", &[])
        .expect("an add from inside a sparse worktree must be possible");

    assert!(inherited.join("root.txt").is_file());
    assert!(inherited.join("a/file.txt").is_file());
    assert!(inherited.join("a/nested/deep.txt").is_file());
    assert!(!inherited.join("b").exists());
    assert!(!inherited.join("crates").exists());
    assert_clean(&inherited);
    assert_eq!(git(&inherited, &["sparse-checkout", "list"]), "a\n");

    // Parity with Git: the same add performed by Git itself from the same
    // sparse worktree selects the same paths.
    let by_git = fixture.path().join("by-git");
    git(
        &sparse,
        &[
            "worktree",
            "add",
            "--quiet",
            "-b",
            "feature/by-git",
            by_git.to_str().expect("utf-8 path"),
        ],
    );
    assert_eq!(
        git(&by_git, &["sparse-checkout", "list"]),
        git(&inherited, &["sparse-checkout", "list"])
    );
    assert!(!by_git.join("b").exists());

    // The inherited profile is a real sparse profile, so it shares the base of
    // an identical cone rather than allocating a full-tree base.
    assert!(result.base_path.join("a/file.txt").is_file());
    assert!(!result.base_path.join("b").exists());
}

// The sparse keys are Git booleans. `yes` turns sparse checkout on exactly as
// `true` does, so the cone is still inherited rather than refused as non-cone.
#[test]
fn an_add_from_a_sparse_worktree_reads_sparse_checkout_as_a_git_boolean() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    let state = fixture.path().join("state");
    let sparse = fixture.path().join("sparse");
    add(&repository, &sparse, &state, "feature/sparse", &["a"]).expect("create sparse worktree");
    git(
        &sparse,
        &["config", "--worktree", "core.sparseCheckout", "yes"],
    );
    assert_eq!(git(&sparse, &["sparse-checkout", "list"]), "a\n");

    let inherited = fixture.path().join("inherited");
    add(&sparse, &inherited, &state, "feature/inherited", &[])
        .expect("core.sparseCheckout=yes is cone-mode sparse checkout");
    assert!(inherited.join("a/file.txt").is_file());
    assert!(!inherited.join("b").exists());
    assert_clean(&inherited);
    assert_eq!(git(&inherited, &["sparse-checkout", "list"]), "a\n");
}

/// Every tracked path with its bytes, so two checkouts can be compared whole.
fn checkout_contents(root: &Path) -> Vec<(String, Vec<u8>)> {
    git(root, &["ls-files", "-z"])
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(|path| {
            let bytes = fs::read(root.join(path)).expect("read checked-out file");
            (path.to_owned(), bytes)
        })
        .collect()
}

// Sparse checkout that Git reads as off leaves a full checkout, whatever the
// spelling and whatever the cone key says, so Riftri must not refuse it.
#[test]
fn sparse_checkout_that_git_reads_as_off_gives_a_full_checkout() {
    for settings in [
        &[("core.sparseCheckout", "no")][..],
        &[
            ("core.sparseCheckout", "false"),
            ("core.sparseCheckoutCone", "true"),
        ][..],
    ] {
        let fixture = tempdir().expect("fixture directory");
        let repository = sparse_fixture_repository(fixture.path());
        for (key, value) in settings {
            git(&repository, &["config", key, value]);
        }
        let state = fixture.path().join("state");
        let destination = fixture.path().join("full");
        add(&repository, &destination, &state, "feature/full", &[])
            .unwrap_or_else(|error| panic!("{settings:?} must not be refused: {error}"));
        assert_clean(&destination);

        let by_git = fixture.path().join("by-git");
        git(
            &repository,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "feature/by-git",
                by_git.to_str().expect("utf-8 path"),
            ],
        );
        assert!(destination.join("b/file.txt").is_file(), "{settings:?}");
        assert_eq!(
            checkout_contents(&destination),
            checkout_contents(&by_git),
            "{settings:?}"
        );
    }
}

// An explicit selection is a deliberate override, not a refinement of whatever
// the surrounding worktree happens to select.
#[test]
fn an_explicit_selection_overrides_the_inherited_cone() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    let state = fixture.path().join("state");
    let sparse = fixture.path().join("sparse");
    add(&repository, &sparse, &state, "feature/sparse", &["a"]).expect("create sparse worktree");

    let overridden = fixture.path().join("overridden");
    add(&sparse, &overridden, &state, "feature/overridden", &["b"])
        .expect("an explicit selection must be honored from inside a sparse worktree");

    assert!(overridden.join("b/file.txt").is_file());
    assert!(!overridden.join("a").exists());
    assert_clean(&overridden);
    assert_eq!(git(&overridden, &["sparse-checkout", "list"]), "b\n");
}

fn compact(repository: &Path, destination: &Path, state: &Path) -> Result<(), String> {
    compact_worktree(CompactWorktreeRequest {
        repository: repository.to_path_buf(),
        destination: destination.to_path_buf(),
        state_dir: Some(state.to_path_buf()),
    })
    .map(|_| ())
    .map_err(|error| error.to_string())
}

#[test]
fn compact_and_inherited_add_preserve_a_quoted_cone() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    git(&repository, &["config", "core.quotePath", "true"]);
    for (dir, file) in [("café", "a"), ("plain", "b")] {
        fs::create_dir(repository.join(dir)).expect("create directory");
        fs::write(repository.join(dir).join(file), file).expect("write file");
    }
    git(&repository, &["add", "--", "café", "plain"]);
    git(
        &repository,
        &["commit", "--quiet", "-m", "add cone fixtures"],
    );

    let state = fixture.path().join("state");
    let add_detached = |repository: &Path, destination: &Path, sparse_directories| {
        add_worktree(AddWorktreeRequest {
            repository: repository.to_owned(),
            destination: destination.to_owned(),
            revision: OsString::from("HEAD"),
            mode: WorktreeMode::Detached,
            state_dir: Some(state.clone()),
            sparse_directories,
        })
        .expect("add detached worktree")
    };
    let view = fixture.path().join("v");
    add_detached(&repository, &view, vec!["café".to_owned()]);
    compact(&repository, &view, &state).expect("compact the quoted cone");
    let inherited = fixture.path().join("w");
    add_detached(&view, &inherited, vec![]);

    for worktree in [&view, &inherited] {
        assert!(worktree.join("café/a").is_file());
        assert!(!worktree.join("plain/b").exists());
        assert_clean(worktree);
    }
}

// Compaction rebuilds a view from the profile it was created with, so it can
// run for a sparse worktree that still holds that profile. It used to refuse
// every sparse worktree outright, leaving no way to reclaim their storage.
#[test]
fn compaction_rebuilds_a_sparse_view_at_its_creation_profile() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    let state = fixture.path().join("state");
    let worktree = fixture.path().join("sparse");
    add(&repository, &worktree, &state, "feature/sparse", &["a"]).expect("create sparse worktree");
    let pointer = fs::read(worktree.join(".git")).expect("read Git pointer");

    compact(&repository, &worktree, &state).expect("a pristine sparse view must be compactable");

    // The rebuilt view is the same sparse shape, with Git identity intact.
    assert!(worktree.join("root.txt").is_file());
    assert!(worktree.join("a/file.txt").is_file());
    assert!(worktree.join("a/nested/deep.txt").is_file());
    assert!(!worktree.join("b").exists());
    assert!(!worktree.join("crates").exists());
    assert_clean(&worktree);
    assert_eq!(git(&worktree, &["sparse-checkout", "list"]), "a\n");
    assert_eq!(
        fs::read(worktree.join(".git")).expect("read Git pointer after compaction"),
        pointer
    );
}

// Git owns selection changes made after the add, and Riftri never rewrites a
// worktree's immutable creation base. A view that no longer holds its creation
// profile therefore has no base describing it, and compaction says which
// profile is which rather than reporting raw configuration back at the user.
#[test]
fn compaction_refuses_a_view_that_no_longer_holds_its_creation_profile() {
    let fixture = tempdir().expect("fixture directory");
    let repository = sparse_fixture_repository(fixture.path());
    let state = fixture.path().join("state");

    // Narrowed to a different cone since the add.
    let changed = fixture.path().join("changed");
    add(&repository, &changed, &state, "feature/changed", &["a"]).expect("create sparse worktree");
    git(&changed, &["sparse-checkout", "set", "--cone", "b"]);
    let error = compact(&repository, &changed, &state).expect_err("a changed cone must refuse");
    assert!(error.contains("created as cone a"), "{error}");
    assert!(error.contains("now holds cone b"), "{error}");

    // Expanded back to a full checkout since the add.
    let disabled = fixture.path().join("disabled");
    add(&repository, &disabled, &state, "feature/disabled", &["a"])
        .expect("create sparse worktree");
    git(&disabled, &["sparse-checkout", "disable"]);
    let error = compact(&repository, &disabled, &state).expect_err("a disabled cone must refuse");
    assert!(error.contains("created as cone a"), "{error}");
    assert!(error.contains("now holds a full checkout"), "{error}");

    // Created full, made sparse afterwards. This used to report
    // `core.sparsecheckout=true` as an unsupported checkout profile.
    let narrowed = fixture.path().join("narrowed");
    add(&repository, &narrowed, &state, "feature/narrowed", &[]).expect("create full worktree");
    git(&narrowed, &["sparse-checkout", "set", "--cone", "a"]);
    let error = compact(&repository, &narrowed, &state).expect_err("a new cone must refuse");
    assert!(error.contains("created as a full checkout"), "{error}");
    assert!(error.contains("now holds cone a"), "{error}");
}
