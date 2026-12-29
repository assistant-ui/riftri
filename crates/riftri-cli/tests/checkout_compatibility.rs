use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[cfg(target_os = "macos")]
use sha2::{Digest, Sha256};
use tempfile::{TempDir, tempdir};

#[path = "support/cow_backend.rs"]
mod cow_backend;

struct RepositoryFixture {
    _directory: TempDir,
    repository: PathBuf,
}

impl RepositoryFixture {
    fn new() -> Self {
        let directory = tempdir().expect("fixture directory");
        let repository = directory.path().join("repository");
        fs::create_dir(&repository).expect("create repository");
        for arguments in [
            &["init", "--quiet"][..],
            &["config", "user.name", "Riftri Tests"][..],
            &["config", "user.email", "riftri@example.invalid"][..],
            &["config", "core.autocrlf", "false"][..],
            // Git for Windows writes core.symlinks=false at init when the
            // system configuration is hidden, and doctor rejects that value.
            &["config", "core.symlinks", "true"][..],
        ] {
            assert_git_success(&repository, arguments);
        }
        fs::write(repository.join("tracked.txt"), "tracked\n").expect("write tracked file");
        assert_git_success(&repository, &["add", "--", "tracked.txt"]);
        assert_git_success(&repository, &["commit", "--quiet", "-m", "initial"]);
        Self {
            _directory: directory,
            repository,
        }
    }

    fn commit(&self, paths: &[&str], message: &str) {
        let mut add = vec!["add", "--"];
        add.extend(paths);
        assert_git_success(&self.repository, &add);
        assert_git_success(&self.repository, &["commit", "--quiet", "-m", message]);
    }
}

#[derive(Clone, Copy, Debug)]
enum UnsafeCheckoutCase {
    NonCanonicalGitLfs,
    NestedEncoding,
    RepositoryAttributes,
    SparseCheckout,
    SubmoduleGitlink,
    SourceBranchConfiguration,
    LinkedWorktreeConfiguration,
    ConfiguredHook(&'static str),
}

impl UnsafeCheckoutCase {
    const ALL: [Self; 10] = [
        Self::NonCanonicalGitLfs,
        Self::NestedEncoding,
        Self::RepositoryAttributes,
        Self::SparseCheckout,
        Self::SubmoduleGitlink,
        Self::SourceBranchConfiguration,
        Self::LinkedWorktreeConfiguration,
        Self::ConfiguredHook("post-checkout"),
        Self::ConfiguredHook("post-index-change"),
        Self::ConfiguredHook("reference-transaction"),
    ];

    fn name(self) -> &'static str {
        match self {
            Self::NonCanonicalGitLfs => "noncanonical-git-lfs",
            Self::NestedEncoding => "nested-encoding",
            Self::RepositoryAttributes => "repository-attributes",
            Self::SparseCheckout => "sparse-checkout",
            Self::SubmoduleGitlink => "submodule-gitlink",
            Self::SourceBranchConfiguration => "source-branch-configuration",
            Self::LinkedWorktreeConfiguration => "linked-worktree-configuration",
            Self::ConfiguredHook(event) => event,
        }
    }

    fn blocker_kind(self) -> &'static str {
        match self {
            Self::NonCanonicalGitLfs => "in-tree-attributes",
            Self::NestedEncoding => "in-tree-attributes",
            Self::RepositoryAttributes => "effective-attributes",
            Self::SparseCheckout => "sparse-checkout",
            Self::SubmoduleGitlink => "submodules",
            Self::SourceBranchConfiguration
            | Self::LinkedWorktreeConfiguration
            | Self::ConfiguredHook(_) => "checkout-configuration",
        }
    }

    fn configure(self, fixture: &RepositoryFixture) {
        match self {
            Self::NonCanonicalGitLfs => {
                fs::write(
                    fixture.repository.join(".gitattributes"),
                    "*.bin filter=lfs -text\n",
                )
                .expect("write incomplete Git LFS attributes");
                fs::write(
                    fixture.repository.join("payload.bin"),
                    "not an LFS pointer\n",
                )
                .expect("write unsafe LFS fixture");
                fixture.commit(
                    &[".gitattributes", "payload.bin"],
                    "incomplete Git LFS attributes",
                );
            }
            Self::NestedEncoding => {
                fs::create_dir(fixture.repository.join("nested")).expect("create nested directory");
                fs::write(
                    fixture.repository.join("nested/.gitattributes"),
                    "*.txt working-tree-encoding=UTF-16\n",
                )
                .expect("write nested attributes");
                fs::write(
                    fixture.repository.join("nested/encoded.txt"),
                    b"\xff\xfee\0n\0c\0o\0d\0e\0d\0\r\0\n\0",
                )
                .expect("write UTF-16 fixture");
                fixture.commit(
                    &["nested/.gitattributes", "nested/encoded.txt"],
                    "nested encoding",
                );
            }
            Self::RepositoryAttributes => {
                fs::write(
                    fixture.repository.join(".git/info/attributes"),
                    "*.txt filter=local\n",
                )
                .expect("write repository attributes");
            }
            Self::SparseCheckout => {
                assert_git_success(
                    &fixture.repository,
                    &["config", "core.sparseCheckout", "true"],
                );
            }
            Self::SubmoduleGitlink => {
                let head =
                    String::from_utf8(git(&fixture.repository, &["rev-parse", "HEAD"]).stdout)
                        .expect("UTF-8 object ID");
                let cache_info = format!("160000,{},vendor/dependency", head.trim());
                assert_git_success(
                    &fixture.repository,
                    &["update-index", "--add", "--cacheinfo", &cache_info],
                );
                fs::write(
                    fixture.repository.join(".gitmodules"),
                    "[submodule \"dependency\"]\n\tpath = vendor/dependency\n\turl = ../dependency\n",
                )
                .expect("write submodule metadata");
                fixture.commit(&[".gitmodules"], "submodule gitlink");
            }
            Self::SourceBranchConfiguration | Self::LinkedWorktreeConfiguration => {
                fs::write(fixture.repository.join(".gitattributes"), "*.txt text\n")
                    .expect("write text attributes");
                fixture.commit(&[".gitattributes"], "text attributes");
                let (condition, common_eol, included_eol) = match self {
                    Self::SourceBranchConfiguration => {
                        let branch = git(&fixture.repository, &["symbolic-ref", "--short", "HEAD"]);
                        assert!(branch.status.success());
                        let branch = String::from_utf8(branch.stdout).expect("UTF-8 branch");
                        (format!("onbranch:{}", branch.trim()), "crlf", "lf")
                    }
                    _ => ("gitdir:**/worktrees/**".to_owned(), "lf", "crlf"),
                };
                let included = fixture._directory.path().join("checkout-config");
                fs::write(&included, format!("[core]\n eol = {included_eol}\n"))
                    .expect("write conditional checkout configuration");
                assert_git_success(&fixture.repository, &["config", "core.eol", common_eol]);
                assert_git_success(
                    &fixture.repository,
                    &[
                        "config",
                        &format!("includeIf.{condition}.path"),
                        included.to_str().expect("UTF-8 configuration path"),
                    ],
                );
            }
            Self::ConfiguredHook(event) => {
                for (key, value) in [
                    ("hook.riftri-test.event", event),
                    ("hook.riftri-test.command", "touch hook-ran"),
                ] {
                    assert_git_success(&fixture.repository, &["config", key, value]);
                }
            }
        }
    }
}

fn git(path: &Path, arguments: &[&str]) -> Output {
    Command::new("git")
        .args(arguments)
        .current_dir(path)
        // The fixture configures its own filters. An inherited Git LFS clean
        // filter can otherwise install hooks while staging pointer blobs.
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run Git fixture command")
}

fn assert_git_success(path: &Path, arguments: &[&str]) {
    let output = git(path, arguments);
    assert!(
        output.status.success(),
        "git {arguments:?} failed: {}",
        String::from_utf8_lossy(&output.stderr),
    );
}

fn riftri(path: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(arguments)
        .current_dir(path)
        .output()
        .expect("run Riftri CLI")
}

#[cfg(unix)]
fn native_cow_supported(fixture: &RepositoryFixture) -> bool {
    let supported = riftri_storage::probe_backends(fixture._directory.path())
        .iter()
        .any(|backend| {
            matches!(
                backend.kind,
                riftri_storage::BackendKind::ApfsClone | riftri_storage::BackendKind::Reflink
            ) && backend.status == riftri_storage::CapabilityStatus::Supported
        });
    cow_backend::native_backend_or_skip(supported)
}

#[cfg(unix)]
#[test]
fn worktree_add_expands_tilde_in_core_hooks_path_like_git() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = RepositoryFixture::new();
    if !native_cow_supported(&fixture) {
        return;
    }

    let home = fixture._directory.path().join("home");
    let hooks = home.join("riftri-hooks");
    fs::create_dir_all(&hooks).expect("create tilde-expanded hooks directory");
    let hook = hooks.join("post-checkout");
    fs::write(&hook, "#!/bin/sh\n: > \"$(pwd)/hook-ran\"\n").expect("write checkout hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))
        .expect("make checkout hook executable");
    assert_git_success(
        &fixture.repository,
        &["config", "core.hooksPath", "~/riftri-hooks"],
    );

    let destination = fixture._directory.path().join("view");
    let state = fixture._directory.path().join("state");
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add"])
        .arg(&destination)
        .args(["--detach", "HEAD", "--state-dir"])
        .arg(&state)
        .current_dir(&fixture.repository)
        .env("HOME", &home)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run Riftri add with a tilde-expanded hooks path");

    assert!(
        output.status.success(),
        "Riftri add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        destination.join("hook-ran").exists(),
        "Riftri skipped the post-checkout hook that Git resolves through HOME"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn canonical_local_git_lfs_object_creates_and_compacts_a_clean_isolated_worktree() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = RepositoryFixture::new();
    let contents = vec![0x5a; 2 * 1024 * 1024];
    let oid = Sha256::digest(&contents)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let pointer = format!(
        "version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {}\n",
        contents.len()
    );
    fs::write(
        fixture.repository.join(".gitattributes"),
        "*.bin filter=lfs diff=lfs merge=lfs -text\n",
    )
    .expect("write canonical LFS attributes");
    fs::write(fixture.repository.join("payload.bin"), &pointer).expect("write LFS pointer");
    let extra_pointers = (0..15)
        .map(|index| format!("payload-{index}.bin"))
        .collect::<Vec<_>>();
    for name in &extra_pointers {
        fs::write(fixture.repository.join(name), &pointer).expect("write repeated LFS pointer");
    }
    let mut tracked = vec![".gitattributes", "payload.bin"];
    tracked.extend(extra_pointers.iter().map(String::as_str));
    fixture.commit(&tracked, "canonical Git LFS pointer");

    let object = fixture
        .repository
        .join(".git/lfs/objects")
        .join(&oid[..2])
        .join(&oid[2..4])
        .join(&oid);
    fs::create_dir_all(object.parent().expect("LFS object parent"))
        .expect("create LFS object store");
    fs::write(&object, &contents).expect("write local LFS object");

    for (key, value) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.required", "true"),
    ] {
        assert_git_success(&fixture.repository, &["config", key, value]);
    }
    let fake_bin = fixture
        .repository
        .parent()
        .expect("repository parent")
        .join("fake-bin");
    fs::create_dir(&fake_bin).expect("create fake executable directory");
    let fake_lfs = fake_bin.join("git-lfs");
    fs::write(
        &fake_lfs,
        format!(
            "#!/bin/sh\ncase \"$1\" in\n  version) printf '%s\\n' 'git-lfs/3.7.0 (riftri fixture)' ;;\n  clean) cat >/dev/null; printf '%s' '{pointer}' ;;\n  *) exit 1 ;;\nesac\n"
        ),
    )
    .expect("write fake git-lfs");
    fs::set_permissions(&fake_lfs, fs::Permissions::from_mode(0o755))
        .expect("make fake git-lfs executable");
    let inherited_path = std::env::var_os("PATH").expect("PATH");
    let mut child_path = fake_bin.into_os_string();
    child_path.push(":");
    child_path.push(inherited_path);

    let destination = fixture
        .repository
        .parent()
        .expect("repository parent")
        .join("lfs-worktree");
    let state = fixture
        .repository
        .parent()
        .expect("repository parent")
        .join("lfs-state");
    let mut add = Command::new(env!("CARGO_BIN_EXE_riftri"));
    let trace = fixture
        .repository
        .parent()
        .unwrap()
        .join("lfs-add-trace.jsonl");
    add.args([
        "worktree",
        "add",
        destination.to_str().expect("UTF-8 destination"),
        "--detach",
        "HEAD",
        "--state-dir",
        state.to_str().expect("UTF-8 state"),
    ])
    .current_dir(&fixture.repository)
    .env("GIT_TRACE2_EVENT", &trace)
    .env("PATH", &child_path)
    .env("GIT_CONFIG_GLOBAL", "/dev/null")
    .env("GIT_CONFIG_NOSYSTEM", "1");
    // An LFS repository with a checkout hook is no longer refused: Riftri runs
    // the hook after creation, as `git worktree add` does. A marker hook keeps
    // this independent of whether git-lfs is on the restricted test PATH.
    let hook = fixture.repository.join(".git/hooks/post-checkout");
    assert!(
        !hook.exists(),
        "host configuration installed a fixture hook"
    );
    fs::write(&hook, "#!/bin/sh\n: > \"$(pwd)/hook-ran\"\n").expect("write fixture hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755))
        .expect("make fixture hook executable");
    // Use a separate destination so the hook-free profile below still starts
    // from an untouched state directory; Riftri's bases are read-only, so a
    // hooked run cannot simply be deleted afterwards.
    let parent = fixture.repository.parent().expect("repository parent");
    let hooked_destination = parent.join("lfs-hooked");
    let hooked_state = parent.join("lfs-hooked-state");
    let with_hook = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "worktree",
            "add",
            hooked_destination.to_str().expect("UTF-8 destination"),
            "--detach",
            "HEAD",
            "--state-dir",
            hooked_state.to_str().expect("UTF-8 state"),
        ])
        .current_dir(&fixture.repository)
        .env("PATH", &child_path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("run LFS add with a checkout hook");
    assert!(
        with_hook.status.success(),
        "{}",
        String::from_utf8_lossy(&with_hook.stderr)
    );
    assert!(
        hooked_destination.join("hook-ran").exists(),
        "the repository's post-checkout hook must run"
    );
    fs::remove_file(&hook).expect("remove only the disposable fixture hook");
    let output = add.output().expect("run Riftri LFS add");
    assert!(
        output.status.success(),
        "Riftri LFS add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let starts = fs::read_to_string(&trace)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|event| event["event"] == "start")
        .collect::<Vec<_>>();
    let pointer_batches = starts
        .iter()
        .filter(|event| {
            event["argv"]
                .as_array()
                .is_some_and(|args| args.iter().any(|arg| arg == "--batch"))
        })
        .count();
    let resets = starts
        .iter()
        .filter_map(|event| event["argv"].as_array())
        .filter(|args| args.iter().any(|arg| arg == "reset"))
        .collect::<Vec<_>>();
    assert_eq!(resets.len(), 1, "LFS add establishes exactly one index");
    assert!(
        resets[0].iter().any(|arg| arg == "--no-refresh"),
        "LFS add must defer content conversion to the mandatory final clean check"
    );
    assert_eq!(
        starts
            .iter()
            .filter_map(|event| event["argv"].as_array())
            .filter(|args| args.iter().any(|arg| arg == "status"))
            .count(),
        1,
        "deferring refresh must preserve the final Git clean check"
    );
    let identity_queries = starts
        .iter()
        .filter(|event| {
            event["argv"]
                .as_array()
                .is_some_and(|args| args.iter().any(|arg| arg == "--git-common-dir"))
        })
        .count();
    assert_eq!(
        identity_queries, 1,
        "LFS must reuse the inspected repository identity"
    );
    assert_eq!(
        pointer_batches, 1,
        "all 16 LFS pointer bodies must share one bounded batch"
    );
    assert_eq!(
        fs::read(destination.join("payload.bin")).expect("read expanded payload"),
        contents
    );
    let status = Command::new("git")
        .args(["status", "--porcelain=v1", "-z"])
        .current_dir(&destination)
        .env("PATH", &child_path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("inspect LFS worktree");
    assert!(status.status.success());
    assert!(status.stdout.is_empty(), "expanded LFS worktree is dirty");

    let compact = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "worktree",
            "compact",
            destination.to_str().expect("UTF-8 destination"),
            "--state-dir",
            state.to_str().expect("UTF-8 state"),
        ])
        .current_dir(&fixture.repository)
        .env("PATH", &child_path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .expect("compact Riftri LFS worktree");
    assert!(
        compact.status.success(),
        "Riftri LFS compaction failed: {}",
        String::from_utf8_lossy(&compact.stderr)
    );
    assert_eq!(
        fs::read(destination.join("payload.bin")).expect("read compacted expanded payload"),
        contents
    );
    for name in &extra_pointers {
        assert_eq!(
            fs::read(destination.join(name)).expect("read compacted LFS pointer"),
            contents
        );
    }

    // Linked worktrees must use the common store, not their private gitdir.
    // A bare repository uses its Git directory directly as that same identity.
    let bare = parent.join("lfs-bare.git");
    assert_git_success(
        &fixture.repository,
        &[
            "clone",
            "--bare",
            "--no-hardlinks",
            ".",
            bare.to_str().unwrap(),
        ],
    );
    for (key, value) in [
        ("filter.lfs.clean", "git-lfs clean -- %f"),
        ("filter.lfs.smudge", "git-lfs smudge -- %f"),
        ("filter.lfs.required", "true"),
    ] {
        assert_git_success(&bare, &["config", key, value]);
    }
    let bare_object = bare
        .join("lfs/objects")
        .join(&oid[..2])
        .join(&oid[2..4])
        .join(&oid);
    fs::create_dir_all(bare_object.parent().unwrap()).unwrap();
    fs::write(&bare_object, &contents).unwrap();
    for (name, source) in [("linked", &destination), ("bare", &bare)] {
        let view = parent.join(format!("lfs-from-{name}"));
        let report = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["worktree", "add", "--detach"])
            .arg(&view)
            .args(["HEAD", "--state-dir"])
            .arg(&state)
            .current_dir(source)
            .env("PATH", &child_path)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            report.status.success(),
            "{name}: {}",
            String::from_utf8_lossy(&report.stderr)
        );
        for file in std::iter::once("payload.bin").chain(extra_pointers.iter().map(String::as_str))
        {
            assert_eq!(fs::read(view.join(file)).unwrap(), contents);
        }
        let clean = Command::new("git")
            .args(["status", "--porcelain=v1", "-z"])
            .current_dir(&view)
            .env("PATH", &child_path)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(clean.status.success());
        assert!(clean.stdout.is_empty());
    }

    fs::write(destination.join("payload.bin"), b"private edit\n").expect("edit private view");
    assert_eq!(
        fs::read(&object).expect("read retained LFS object"),
        vec![0x5a; 2 * 1024 * 1024],
        "private worktree edit changed the local LFS object"
    );
}

#[test]
fn doctor_names_a_corrupt_object_store_instead_of_calling_head_unborn() {
    let fixture = RepositoryFixture::new();
    let head = git(&fixture.repository, &["rev-parse", "HEAD"]);
    assert!(head.status.success());
    let head = String::from_utf8(head.stdout)
        .expect("UTF-8 object ID")
        .trim()
        .to_owned();
    let object = fixture
        .repository
        .join(".git/objects")
        .join(&head[..2])
        .join(&head[2..]);
    let mut permissions = fs::metadata(&object)
        .expect("loose object metadata")
        .permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    fs::set_permissions(&object, permissions).expect("make loose object writable");
    fs::remove_file(&object).expect("delete loose object");

    let doctor = riftri(&fixture.repository, &["doctor", "--json"]);
    assert!(
        doctor.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor.stderr),
    );
    let report: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
    assert_eq!(report["repository"]["available"], false);
    let error = report["repository"]["error"]
        .as_str()
        .expect("repository error");
    assert!(error.contains("unreadable"), "{error}");
    assert!(error.contains("corrupt"), "{error}");
    assert!(error.contains(&head), "{error}");
    assert!(!error.contains("unborn"), "{error}");
    let blockers = report["destination_readiness"]["blockers"]
        .as_array()
        .expect("readiness blockers");
    assert!(
        blockers.iter().any(|blocker| {
            blocker["kind"] == "repository"
                && blocker["explanation"]
                    .as_str()
                    .is_some_and(|explanation| explanation.contains("corrupt"))
        }),
        "{blockers:?}"
    );

    let human = riftri(&fixture.repository, &["doctor"]);
    assert!(human.status.success());
    let stdout = String::from_utf8(human.stdout).expect("UTF-8 doctor output");
    assert!(stdout.contains("Repository: unavailable ("), "{stdout}");
    assert!(stdout.contains("unreadable"), "{stdout}");
    assert!(stdout.contains("corrupt"), "{stdout}");
    assert!(!stdout.contains("unborn"), "{stdout}");
}

#[test]
fn doctor_keeps_the_friendly_message_for_a_genuinely_unborn_head() {
    let directory = tempdir().expect("fixture directory");
    let repository = directory.path().join("repository");
    fs::create_dir(&repository).expect("create repository");
    for arguments in [
        &["init", "--quiet"][..],
        &["config", "user.name", "Riftri Tests"][..],
        &["config", "user.email", "riftri@example.invalid"][..],
    ] {
        assert_git_success(&repository, arguments);
    }

    let doctor = riftri(&repository, &["doctor", "--json"]);
    assert!(
        doctor.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor.stderr),
    );
    let report: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
    assert_eq!(report["repository"]["available"], true);
    assert_eq!(
        report["repository"]["value"]["head_commit"],
        serde_json::Value::Null
    );
    assert_eq!(
        report["repository_compatibility"]["error"],
        "repository HEAD is unborn; commit a tree first"
    );

    let human = riftri(&repository, &["doctor"]);
    assert!(human.status.success());
    let stdout = String::from_utf8(human.stdout).expect("UTF-8 doctor output");
    assert!(stdout.contains("HEAD: unborn"), "{stdout}");
    assert!(
        stdout.contains("repository HEAD is unborn; commit a tree first"),
        "{stdout}"
    );
}

#[test]
fn global_identity_includes_do_not_block_checkout_but_other_keys_do() {
    let fixture = RepositoryFixture::new();
    let global = fixture._directory.path().join("global-config");
    let included = fixture._directory.path().join("identity-config");
    for condition in ["gitdir:**/repository/.git", "gitdir:**/worktrees/**"] {
        fs::write(
            &global,
            // Repeated references must retain both the source/destination
            // checks and the unsafe/nested-key refusals below.
            format!("[includeIf \"{condition}\"]\n path = identity-config\n").repeat(32),
        )
        .expect("write global configuration");
        for (case, (contents, compatible)) in [
            (
                "[user]\n name = Work User\n email = work@example.invalid\n",
                true,
            ),
            (
                "[user]\n signingKey = key\n[commit]\n gpgSign = false\n[tag]\n gpgSign = false\n[gpg]\n format = ssh\n program = gpg\n[gpg \"ssh\"]\n program = ssh-keygen\n allowedSignersFile = signers\n[core]\n sshCommand = ssh -i work-key\n",
                true,
            ),
            // Configured hooks for events an add never fires.
            (
                "[user]\n email = work@example.invalid\n[hook \"Tracer\"]\n command = tracer\n event = pre-push\n event = prepare-commit-msg\n",
                true,
            ),
            ("[hook \"Tracer\"]\n event = pre-push\n event = post-index-change\n", false),
            ("[hook \"Tracer\"]\n event = reference-transaction\n", false),
            ("[hook \"Tracer\"]\n event = post-checkout\n", false),
            ("[hook \"post-checkout\"]\n enabled = false\n", false),
            ("[hook \"Tracer\"]\n event = unknown-event\n", false),
            ("[core]\n eol = crlf\n", false),
            ("[include]\n path = hidden-config\n", false),
        ]
        .into_iter()
        .enumerate()
        {
            fs::write(&included, contents).expect("write included configuration");
            let doctor = Command::new(env!("CARGO_BIN_EXE_riftri"))
                .args(["doctor", "--json"])
                .current_dir(&fixture.repository)
                .env("GIT_CONFIG_GLOBAL", &global)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .output()
                .expect("run doctor with global configuration");
            assert!(doctor.status.success(), "{:?}", doctor);
            let report: serde_json::Value =
                serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
            assert_eq!(
                report["repository_compatibility"]["value"]["compatible"], compatible,
                "case {case}, condition {condition}, configuration {contents}, report {report}",
            );
            #[cfg(target_os = "macos")]
            if compatible {
                let destination = fixture._directory.path().join(format!(
                    "{}-identity-{case}",
                    if condition.contains("worktrees") {
                        "destination"
                    } else {
                        "source"
                    }
                ));
                let state = fixture._directory.path().join("state");
                let add = Command::new(env!("CARGO_BIN_EXE_riftri"))
                    .args(["worktree", "add"])
                    .arg(&destination)
                    .args(["--detach", "HEAD", "--state-dir"])
                    .arg(&state)
                    .current_dir(&fixture.repository)
                    .env("GIT_CONFIG_GLOBAL", &global)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .output()
                    .expect("add with global identity configuration");
                assert!(add.status.success(), "{add:?}");
                assert_eq!(
                    fs::read(destination.join("tracked.txt")).unwrap(),
                    b"tracked\n"
                );
                let status = Command::new("git")
                    .args(["status", "--porcelain"])
                    .current_dir(&destination)
                    .env("GIT_CONFIG_GLOBAL", &global)
                    .env("GIT_CONFIG_NOSYSTEM", "1")
                    .output()
                    .expect("inspect worktree");
                assert!(status.status.success(), "{status:?}");
                assert!(status.stdout.is_empty(), "{status:?}");
            }
        }
    }
}

#[test]
fn unsafe_checkout_inputs_are_diagnosed_and_rejected_without_mutation() {
    for case in UnsafeCheckoutCase::ALL {
        let fixture = RepositoryFixture::new();
        case.configure(&fixture);
        let destination = fixture
            .repository
            .parent()
            .expect("repository parent")
            .join(format!("{} worktree", case.name()));
        let state = fixture
            .repository
            .parent()
            .expect("repository parent")
            .join(format!("{} state", case.name()));
        let worktrees_before = git(
            &fixture.repository,
            &["worktree", "list", "--porcelain", "-z"],
        );
        assert!(worktrees_before.status.success());

        let doctor = riftri(&fixture.repository, &["doctor", "--json"]);
        assert!(
            doctor.status.success(),
            "doctor failed for {case:?}: {}",
            String::from_utf8_lossy(&doctor.stderr),
        );
        let report: serde_json::Value =
            serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
        let compatibility = &report["repository_compatibility"]["value"];
        assert_eq!(
            compatibility["compatible"], false,
            "{case:?} was unexpectedly compatible",
        );
        let blocker_kinds = compatibility["blockers"]
            .as_array()
            .expect("compatibility blockers")
            .iter()
            .filter_map(|blocker| blocker["kind"].as_str())
            .collect::<Vec<_>>();
        assert!(
            blocker_kinds.contains(&case.blocker_kind()),
            "{case:?} blockers were {blocker_kinds:?}",
        );
        assert!(!state.exists(), "doctor created state for {case:?}");

        let add = riftri(
            &fixture.repository,
            &[
                "worktree",
                "add",
                destination.to_str().expect("UTF-8 destination"),
                "--detach",
                "HEAD",
                "--state-dir",
                state.to_str().expect("UTF-8 state path"),
            ],
        );
        assert!(
            !add.status.success(),
            "unsafe add succeeded for {case:?}: {}",
            String::from_utf8_lossy(&add.stdout),
        );
        if let UnsafeCheckoutCase::ConfiguredHook(event) = case {
            assert!(
                String::from_utf8_lossy(&add.stderr).contains(event),
                "{add:?}"
            );
            assert!(!fixture.repository.join("hook-ran").exists());
        }
        assert!(
            !destination.exists(),
            "add created destination for {case:?}"
        );
        assert!(!state.exists(), "add created state for {case:?}");
        let worktrees_after = git(
            &fixture.repository,
            &["worktree", "list", "--porcelain", "-z"],
        );
        assert!(worktrees_after.status.success());
        assert_eq!(
            worktrees_after.stdout, worktrees_before.stdout,
            "add changed Git metadata for {case:?}",
        );
    }
}

/// Git runs `post-checkout` with its stdout on stderr and no stdin. Riftri let
/// the hook inherit both, so a hook that printed anything corrupted the
/// `--json` document on stdout: the Node client then rejected an add that had
/// succeeded. A hook reading stdin could also consume the caller's input.
#[cfg(unix)]
#[test]
fn post_checkout_hook_output_stays_off_json_stdout_like_git() {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;

    let fixture = RepositoryFixture::new();
    if !native_cow_supported(&fixture) {
        return;
    }
    let hook = fixture.repository.join(".git/hooks/post-checkout");
    fs::write(
        &hook,
        "#!/bin/sh\necho 'hook on stdout'\necho 'hook on stderr' >&2\ncat > \"$(pwd)/hook-stdin\"\n",
    )
    .expect("write hook");
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).expect("chmod hook");
    let parent = fixture.repository.parent().unwrap();
    let destination = parent.join("hooked");

    let mut child = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "worktree",
            "add",
            destination.to_str().unwrap(),
            "--detach",
            "--json",
            "--no-progress",
            "--state-dir",
            parent.join("state").to_str().unwrap(),
        ])
        .current_dir(&fixture.repository)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("run add");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"caller input\n")
        .expect("offer stdin");
    let output = child.wait_with_output().expect("wait for add");

    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("stdout is only the JSON document");
    assert_eq!(report["post_checkout"]["exit_code"], 0);
    assert!(String::from_utf8_lossy(&output.stderr).contains("hook on stdout"));
    assert_eq!(
        fs::read(destination.join("hook-stdin")).expect("hook ran"),
        b"",
        "the hook must not read the caller's stdin"
    );
}
