use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[cfg(unix)]
use tempfile::tempdir;

mod support;
use support::{WritableTempDir, writable_tempdir};
#[cfg(unix)]
#[path = "support/real_git.rs"]
mod real_git;

fn fresh_shell_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    // These fixtures test initial activation, not the caller's active session.
    // Strip only its recorded shim directories; preserve other PATH entries
    // (including non-UTF-8 paths) and never mutate the test process environment.
    let shim_directories: Vec<_> = ["RIFTRI_SHELL_SHIM_DIR", "RIFTRI_PROCESS_SHIM_DIR"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .collect();
    let mut command = Command::new(program);
    if let Some(path) = std::env::var_os("PATH") {
        command.env(
            "PATH",
            std::env::join_paths(
                std::env::split_paths(&path).filter(|entry| !shim_directories.contains(entry)),
            )
            .expect("fixture PATH"),
        );
    }
    for variable in [
        "RIFTRI_SHELL_SHIM_DIR",
        "RIFTRI_PROCESS_SHIM_DIR",
        "RIFTRI_SHIM_ACTIVE",
        "RIFTRI_REAL_GIT",
        "RIFTRI_CACHE_DIR",
        "RIFTRI_BYPASS",
    ] {
        command.env_remove(variable);
    }
    command
}

#[cfg(unix)]
#[test]
fn activation_fixtures_do_not_reuse_an_inherited_hook() {
    let cache = tempdir().expect("parent shell cache");
    let output = fresh_shell_command("sh")
        .args([
            "-ec",
            "eval \"$(\"$RIFTRI_TEST_BIN\" shell hook sh)\"\n\
             exec \"$RIFTRI_TEST_EXECUTABLE\" shell_ --test-threads=1",
        ])
        .env("RIFTRI_TEST_BIN", env!("CARGO_BIN_EXE_riftri"))
        .env("RIFTRI_TEST_EXECUTABLE", std::env::current_exe().unwrap())
        .env("RIFTRI_CACHE_DIR", cache.path())
        .output()
        .expect("run activation fixtures inside a hooked shell");
    assert!(
        output.status.success(),
        "inherited-hook fixtures failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

struct RepositoryFixture {
    directory: WritableTempDir,
    repository: PathBuf,
}

impl RepositoryFixture {
    fn new() -> Self {
        let directory = writable_tempdir().expect("fixture directory");
        let repository = directory.path().join("repository");
        fs::create_dir(&repository).expect("create repository");
        for arguments in [
            &["init", "--quiet"][..],
            &["config", "user.name", "Riftri Tests"][..],
            &["config", "user.email", "riftri@example.invalid"][..],
            &["config", "core.autocrlf", "false"][..],
        ] {
            assert!(git(&repository, arguments).status.success());
        }
        fs::write(repository.join("tracked.txt"), "tracked\n").expect("write tracked file");
        assert!(
            git(&repository, &["add", "--", "tracked.txt"])
                .status
                .success()
        );
        assert!(
            git(&repository, &["commit", "--quiet", "-m", "initial"])
                .status
                .success()
        );
        Self {
            directory,
            repository,
        }
    }
}

fn git(path: &Path, arguments: &[&str]) -> Output {
    Command::new("git")
        .args(arguments)
        .current_dir(path)
        .output()
        .expect("run Git fixture command")
}

fn riftri(path: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(arguments)
        .current_dir(path)
        .output()
        .expect("run Riftri CLI")
}

#[test]
fn enable_and_disable_change_only_repository_local_config() {
    let fixture = RepositoryFixture::new();

    let enabled = riftri(&fixture.repository, &["enable"]);
    assert!(
        enabled.status.success(),
        "enable failed: {}",
        String::from_utf8_lossy(&enabled.stderr)
    );
    assert_eq!(
        git(
            &fixture.repository,
            &["config", "--local", "--get", "riftri.enabled"]
        )
        .stdout,
        b"true\n"
    );
    let doctor = riftri(&fixture.repository, &["doctor"]);
    assert!(doctor.status.success());
    assert!(String::from_utf8_lossy(&doctor.stdout).contains("Repository enabled: yes"));

    let disabled = riftri(&fixture.repository, &["disable"]);
    assert!(
        disabled.status.success(),
        "disable failed: {}",
        String::from_utf8_lossy(&disabled.stderr)
    );
    assert_eq!(
        git(
            &fixture.repository,
            &["config", "--local", "--get", "riftri.enabled"]
        )
        .status
        .code(),
        Some(1)
    );
}

#[test]
fn activation_addresses_the_repository_git_opens_under_a_work_tree_override() {
    let fixture = RepositoryFixture::new();
    let other = RepositoryFixture::new();
    let enabled = |repository: &Path| {
        git(
            repository,
            &["config", "--local", "--get", "riftri.enabled"],
        )
        .stdout
    };
    let overridden = |arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(arguments)
            .env("GIT_WORK_TREE", &other.repository)
            .current_dir(&fixture.repository)
            .output()
            .expect("run Riftri CLI under GIT_WORK_TREE")
    };

    assert!(overridden(&["enable"]).status.success());
    assert_eq!(enabled(&fixture.repository), b"true\n");
    assert!(enabled(&other.repository).is_empty());

    assert!(riftri(&other.repository, &["enable"]).status.success());
    assert!(overridden(&["disable"]).status.success());
    assert!(enabled(&fixture.repository).is_empty());
    assert_eq!(enabled(&other.repository), b"true\n");
}

#[test]
fn state_unregister_accepts_missing_relative_parent_paths() {
    let fixture = RepositoryFixture::new();
    let directory = fs::canonicalize(fixture.directory.path()).expect("resolve fixture directory");
    let missing = directory.join("removed-custom-state");
    let existing = directory.join("existing-custom-state");
    fs::create_dir(&existing).expect("create existing state directory");
    for state in [&missing, &existing] {
        assert!(
            git(
                &fixture.repository,
                &[
                    "config",
                    "--local",
                    "--add",
                    "riftri.stateDirectory",
                    state.to_str().expect("UTF-8 fixture state path"),
                ],
            )
            .status
            .success()
        );
    }

    let refused = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["state", "unregister"])
        .arg(&existing)
        .arg("--repository")
        .arg(&fixture.repository)
        .output()
        .expect("refuse existing state registration");
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("still exists"));

    let unregistered = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["state", "unregister", "../removed-custom-state"])
        .arg("--repository")
        .arg(&fixture.repository)
        .current_dir(&fixture.repository)
        .output()
        .expect("unregister missing state directory");
    assert!(
        unregistered.status.success(),
        "{}",
        String::from_utf8_lossy(&unregistered.stderr)
    );
    assert!(
        String::from_utf8_lossy(&unregistered.stdout).contains("Unregistered missing Riftri state")
    );
    assert!(!missing.exists());

    let unknown = riftri(
        &fixture.repository,
        &["state", "unregister", "../never-registered"],
    );
    assert_eq!(unknown.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("not registered"));

    let registered = git(
        &fixture.repository,
        &[
            "config",
            "--local",
            "--path",
            "--get-all",
            "riftri.stateDirectory",
        ],
    );
    assert!(registered.status.success());
    assert_eq!(
        String::from_utf8_lossy(&registered.stdout).trim(),
        existing.to_string_lossy()
    );
}

#[test]
fn state_unregister_help_hides_the_legacy_alias() {
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["state", "--help"])
        .output()
        .expect("state help");
    assert!(output.status.success());
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("unregister"), "{help}");
    assert!(!help.contains("forget-missing"), "{help}");

    for command in ["unregister", "forget-missing"] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["state", command, "--help"])
            .output()
            .expect("unregister help");
        assert!(output.status.success());
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(help.contains("missing state directory"), "{help}");
        assert!(help.contains("No files are deleted"), "{help}");
    }
}

#[cfg(unix)]
#[test]
fn state_unregister_keeps_existing_files_and_symlinks_registered() {
    use std::os::unix::fs::symlink;

    let fixture = RepositoryFixture::new();
    let root = fs::canonicalize(fixture.directory.path()).expect("resolve fixture");
    let file = root.join("state-file");
    let dangling = root.join("dangling-state");
    let link = root.join("linked-state");
    fs::write(&file, "keep me\n").expect("existing file");
    symlink(root.join("absent"), &dangling).expect("dangling symlink");
    symlink(&file, &link).expect("existing symlink target");
    for path in [&file, &dangling, &link] {
        assert!(
            Command::new("git")
                .args(["config", "--local", "--add", "riftri.stateDirectory"])
                .arg(path)
                .current_dir(&fixture.repository)
                .status()
                .unwrap()
                .success()
        );
    }
    let before = git(
        &fixture.repository,
        &[
            "config",
            "--local",
            "--null",
            "--get-all",
            "riftri.stateDirectory",
        ],
    )
    .stdout;
    for command in ["unregister", "forget-missing"] {
        for path in [&file, &dangling, &link] {
            let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
                .args(["state", command])
                .arg(path)
                .current_dir(&fixture.repository)
                .output()
                .expect("reject existing entry");
            assert_eq!(output.status.code(), Some(3));
            assert!(String::from_utf8_lossy(&output.stderr).contains("still exists"));
        }
    }
    let after = git(
        &fixture.repository,
        &[
            "config",
            "--local",
            "--null",
            "--get-all",
            "riftri.stateDirectory",
        ],
    )
    .stdout;
    assert_eq!(after, before);
    assert_eq!(fs::read_to_string(&file).unwrap(), "keep me\n");
    assert_eq!(fs::read_link(&dangling).unwrap(), root.join("absent"));
    assert_eq!(fs::read_link(&link).unwrap(), file);
}

#[cfg(unix)]
#[test]
fn state_unregister_and_legacy_alias_resolve_native_paths_through_parent_symlinks() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::symlink;

    for command in ["forget-missing", "unregister"] {
        let fixture = RepositoryFixture::new();
        let root = fs::canonicalize(fixture.directory.path()).expect("resolve fixture");
        let parent = root.join("real parent");
        let alias = root.join("parent alias");
        fs::create_dir(&parent).expect("state parent");
        symlink(&parent, &alias).expect("parent alias");
        let name = OsString::from_vec(b"missing-state-\xff".to_vec());
        let registered = parent.join(&name);
        assert!(
            Command::new("git")
                .args(["config", "--local", "--add", "riftri.stateDirectory"])
                .arg(&registered)
                .current_dir(&fixture.repository)
                .status()
                .unwrap()
                .success()
        );
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["state", command])
            .arg(Path::new("../parent alias").join(&name))
            .current_dir(&fixture.repository)
            .output()
            .expect("unregister native path");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!registered.exists());
        assert_eq!(fs::read_link(&alias).unwrap(), parent);
        assert_eq!(
            git(
                &fixture.repository,
                &["config", "--local", "--get-all", "riftri.stateDirectory"]
            )
            .status
            .code(),
            Some(1)
        );
    }
}

#[test]
fn doctor_reports_checkout_compatibility_before_mutation() {
    let fixture = RepositoryFixture::new();

    let doctor = riftri(&fixture.repository, &["doctor"]);
    assert!(
        doctor.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    assert!(
        String::from_utf8_lossy(&doctor.stdout)
            .contains("Repository checkout compatibility (HEAD): supported")
    );
    assert!(!fixture.repository.join(".git/riftri").exists());
}

#[test]
fn doctor_explains_destination_readiness_and_repository_activation() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("future-worktree");

    let doctor = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["doctor", "--destination"])
        .arg(&destination)
        .arg("--json")
        .current_dir(&fixture.repository)
        .output()
        .expect("run destination-aware doctor");
    assert!(
        doctor.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );

    let report: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
    let readiness = &report["destination_readiness"];
    assert_eq!(
        readiness["destination"],
        destination.to_string_lossy().as_ref()
    );
    assert_eq!(readiness["copy_on_write"], readiness["backend"].is_string());
    if readiness["backend"].is_string() {
        assert_eq!(readiness["status"], "needs-activation");
        let root = git(
            &fixture.repository,
            &["rev-parse", "--path-format=absolute", "--show-toplevel"],
        );
        assert!(root.status.success());
        let root = String::from_utf8(root.stdout).expect("UTF-8 fixture root");
        assert_eq!(
            readiness["next_command"],
            format!(
                "riftri enable '{}'",
                root.strip_suffix('\n').expect("Git path terminator")
            )
        );
    } else {
        assert_eq!(readiness["status"], "blocked");
        assert!(
            readiness["blockers"]
                .as_array()
                .expect("readiness blockers")
                .iter()
                .any(|blocker| blocker["kind"] == "storage-backend")
        );
    }
    assert!(
        readiness["blockers"]
            .as_array()
            .expect("readiness blockers")
            .iter()
            .any(|blocker| {
                blocker["kind"] == "repository-activation"
                    && blocker["remedy"].as_str().is_some_and(|remedy| {
                        remedy.contains("riftri enable")
                            && remedy.contains("one repository at a time")
                    })
            })
    );
    assert!(!fixture.repository.join(".git/riftri").exists());
    assert!(!destination.exists());
}

/// Activation gates only transparent interception, so doctor must not present
/// it as something the explicit add needs, and that add must then succeed.
#[test]
fn doctor_activation_notice_does_not_gate_the_explicit_add() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("explicit-add");

    let doctor = riftri(
        &fixture.repository,
        &[
            "doctor",
            "--destination",
            destination.to_str().expect("UTF-8 fixture destination"),
            "--json",
        ],
    );
    assert!(doctor.status.success());
    let report: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
    let readiness = &report["destination_readiness"];
    let activation = readiness["blockers"]
        .as_array()
        .expect("readiness blockers")
        .iter()
        .find(|blocker| blocker["kind"] == "repository-activation")
        .expect("activation notice for a repository that is not enabled");
    for (field, command) in [
        (
            "explanation",
            "explicit `riftri worktree add` does not need it",
        ),
        ("remedy", "Only ordinary `git worktree add` needs this"),
    ] {
        let text = activation[field].as_str().expect("activation text");
        assert!(text.contains(command), "{field}: {text}");
    }
    if readiness["status"] != "needs-activation" {
        return;
    }

    let add = riftri(
        &fixture.repository,
        &[
            "worktree",
            "add",
            destination.to_str().expect("UTF-8 fixture destination"),
            "--detach",
            "HEAD",
        ],
    );
    assert!(
        add.status.success(),
        "explicit add after needs-activation failed: {}",
        String::from_utf8_lossy(&add.stderr)
    );
    assert!(
        git(&destination, &["status", "--porcelain"])
            .stdout
            .is_empty()
    );
    assert!(
        git(&fixture.repository, &["config", "--get", "riftri.enabled"])
            .stdout
            .is_empty(),
        "the explicit add must not enable the repository"
    );
}

#[cfg(unix)]
#[test]
fn doctor_json_preserves_non_utf8_destination_paths() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let fixture = RepositoryFixture::new();
    let destination = OsStr::from_bytes(b"destination-\xff");
    let doctor = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["doctor", "--destination"])
        .arg(destination)
        .arg("--json")
        .current_dir(&fixture.repository)
        .output()
        .expect("run doctor with a native path");
    assert!(
        doctor.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
    assert_eq!(report["native_path_encoding"], "unix-bytes-hex");
    assert_eq!(
        report["destination_readiness"]["destination"],
        "destination-\u{fffd}"
    );
    assert_eq!(
        report["destination_readiness"]["destination_native_hex"],
        "64657374696e6174696f6e2dff"
    );
    for capability in report["storage_capabilities"].as_array().unwrap() {
        if let Some(volume) = capability.get("volume") {
            assert_eq!(volume["requested_path"], "destination-\u{fffd}");
            assert_eq!(
                volume["requested_path_native_hex"],
                "64657374696e6174696f6e2dff"
            );
            let probe_hex = volume["probe_path_native_hex"].as_str().unwrap();
            let probe_bytes: Vec<u8> = (0..probe_hex.len())
                .step_by(2)
                .map(|index| u8::from_str_radix(&probe_hex[index..index + 2], 16).unwrap())
                .collect();
            assert_eq!(
                probe_bytes,
                fs::canonicalize(&fixture.repository)
                    .unwrap()
                    .as_os_str()
                    .as_bytes()
            );
        }
    }
    assert!(!fixture.repository.join(destination).exists());
    assert!(!fixture.repository.join(".git/riftri").exists());
}

/// A missing parent is no longer a blocker: `worktree add` creates missing
/// leading directories the way `git worktree add` does (#423). Doctor still
/// never creates anything itself.
#[test]
fn doctor_accepts_missing_destination_parents_without_creating_them() {
    for relative in [true, false] {
        let fixture = RepositoryFixture::new();
        assert!(riftri(&fixture.repository, &["enable"]).status.success());
        let path = Path::new("missing/nested/view");
        let absolute = fixture.repository.join(path);
        let destination = if relative { path } else { absolute.as_path() };

        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["doctor", "--destination"])
            .arg(destination)
            .arg("--json")
            .current_dir(&fixture.repository)
            .output()
            .expect("inspect destination");
        assert!(output.status.success());
        let report: serde_json::Value =
            serde_json::from_slice(&output.stdout).expect("parse doctor JSON");
        let readiness = &report["destination_readiness"];
        assert!(
            !readiness["blockers"]
                .as_array()
                .unwrap()
                .iter()
                .any(|blocker| blocker["kind"] == "destination-parent"),
            "a missing parent must not block: {readiness}"
        );
        if readiness["backend"].is_string() {
            assert_eq!(readiness["status"], "ready", "{readiness}");
            assert!(
                readiness["next_command"]
                    .as_str()
                    .unwrap()
                    .contains("worktree add")
            );
        }
        assert!(!fixture.repository.join("missing").exists());
        assert!(!fixture.repository.join(".git/riftri").exists());
    }
}

/// Under interception an ordinary `git worktree add` must behave as it does
/// without Riftri: Git creates missing leading directories, so enabling
/// Riftri must not turn that command into a failure (#423). Agent layouts
/// such as `.worktrees/<task>` hit this on first use.
/// A freshly initialized repository has no commit, so there is nothing to
/// clone. Real Git creates the worktree on a new orphan branch (Git 2.42 and
/// later); the shim refused instead, so an agent starting a new project with
/// Riftri enabled could not add a worktree at all. Whatever Git does here, the
/// shim must do the same.
#[test]
fn intercepted_add_in_a_repository_without_commits_behaves_like_git() {
    let directory = writable_tempdir().expect("fixture directory");
    let plain_repo = directory.path().join("plain/repository");
    let enabled_repo = directory.path().join("enabled/repository");
    for repo in [&plain_repo, &enabled_repo] {
        fs::create_dir_all(repo).expect("create repository");
        assert!(git(repo, &["init", "--quiet"]).status.success());
    }
    assert!(riftri(&enabled_repo, &["enable"]).status.success());

    let destination = "../view";
    let arguments = ["worktree", "add", "-b", "task", destination];
    let plain = git(&plain_repo, &arguments);
    let intercepted = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git"])
        .args(arguments)
        .current_dir(&enabled_repo)
        .output()
        .expect("intercepted add");

    assert_eq!(
        intercepted.status.code(),
        plain.status.code(),
        "plain Git: {}\nintercepted: {}",
        String::from_utf8_lossy(&plain.stderr),
        String::from_utf8_lossy(&intercepted.stderr)
    );
    if plain.status.success() {
        let head = git(&enabled_repo.join(destination), &["symbolic-ref", "HEAD"]);
        assert_eq!(
            String::from_utf8_lossy(&head.stdout).trim(),
            "refs/heads/task"
        );
    } else {
        assert_eq!(intercepted.stderr, plain.stderr);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn intercepted_worktree_add_creates_missing_parent_directories_like_git() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let destination = fixture
        .directory
        .path()
        .join("agents")
        .join("task-1")
        .join("wt");
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "add", "-b", "task-1"])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("intercepted add");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    assert!(destination.join(".git").exists());
    let status = git(&destination, &["status", "--porcelain=v1"]);
    assert!(status.status.success());
    assert!(status.stdout.is_empty(), "the new worktree must be clean");
    let listed = git(&fixture.repository, &["worktree", "list", "--porcelain"]);
    assert!(
        String::from_utf8_lossy(&listed.stdout).contains("task-1"),
        "Git must list the new worktree"
    );
}

#[test]
fn doctor_blocks_a_file_as_the_destination_parent() {
    let fixture = RepositoryFixture::new();
    let doctor = riftri(
        &fixture.repository,
        &["doctor", "--destination", "tracked.txt/view", "--json"],
    );
    assert!(doctor.status.success());
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).unwrap();
    let readiness = &report["destination_readiness"];
    assert_eq!(readiness["status"], "blocked");
    assert!(
        readiness["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|blocker| {
                blocker["kind"] == "destination-parent"
                    && blocker["explanation"]
                        .as_str()
                        .unwrap()
                        .contains("not a directory")
            })
    );
    assert_eq!(
        fs::read(fixture.repository.join("tracked.txt")).unwrap(),
        b"tracked\n"
    );
    assert!(!fixture.repository.join(".git/riftri").exists());
}

#[test]
fn doctor_human_output_leads_with_a_decisive_destination_summary() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("human-summary");

    let doctor = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["doctor", "--destination"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("run destination-aware doctor");
    assert!(doctor.status.success());

    let stdout = String::from_utf8_lossy(&doctor.stdout);
    assert!(stdout.starts_with("Riftri doctor\nDestination readiness: "));
    assert!(stdout.contains(&format!("Destination: {}", destination.display())));
    assert!(stdout.contains("Copy-on-write: "));
    assert!(stdout.contains("OverlayFS helper: "));
    assert!(stdout.contains("repository-activation:"));
}

#[test]
fn doctor_marks_an_enabled_supported_destination_ready() {
    let fixture = RepositoryFixture::new();
    let destination = fixture
        .directory
        .path()
        .join("ready worktree ' $HOME ; [x]");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let doctor = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["doctor", "--destination"])
        .arg(&destination)
        .arg("--json")
        .current_dir(&fixture.repository)
        .output()
        .expect("run destination-aware doctor");
    assert!(doctor.status.success());

    let report: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
    let readiness = &report["destination_readiness"];
    if readiness["backend"].is_string() {
        assert_eq!(readiness["status"], "ready");
        assert_eq!(readiness["copy_on_write"], true);
        assert_eq!(readiness["blockers"], serde_json::json!([]));
        let quoted_destination = riftri_core::shell_quoted_path(&destination)
            .expect("representable fixture destination");
        let root = git(
            &fixture.repository,
            &["rev-parse", "--path-format=absolute", "--show-toplevel"],
        );
        assert!(root.status.success());
        let root = String::from_utf8(root.stdout).expect("UTF-8 fixture root");
        let quoted_root = riftri_core::shell_quoted_path(Path::new(
            root.strip_suffix('\n').expect("Git path terminator"),
        ))
        .expect("representable fixture root");
        assert_eq!(
            readiness["next_command"],
            format!(
                "riftri worktree add {quoted_destination} --detach HEAD --repository {quoted_root}"
            )
        );
    } else {
        assert_eq!(readiness["status"], "blocked");
        assert_eq!(readiness["copy_on_write"], false);
    }
    assert!(!fixture.repository.join(".git/riftri").exists());
    assert!(!destination.exists());

    #[cfg(unix)]
    if readiness["backend"].is_string() {
        let command = readiness["next_command"].as_str().expect("next command");
        let added = Command::new("sh")
            .args([
                "-c",
                &format!("riftri() {{ \"$RIFTRI_TEST_BINARY\" \"$@\"; }}\n{command}"),
            ])
            .env("RIFTRI_TEST_BINARY", env!("CARGO_BIN_EXE_riftri"))
            .current_dir(&fixture.repository)
            .output()
            .expect("run suggested command");
        assert!(
            added.status.success(),
            "{}",
            String::from_utf8_lossy(&added.stderr)
        );
        assert_eq!(
            fs::read(destination.join("tracked.txt")).expect("read exact destination"),
            b"tracked\n"
        );
        let status = git(&destination, &["status", "--porcelain"]);
        assert!(status.status.success());
        assert!(status.stdout.is_empty());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn doctor_commands_keep_the_selected_repository_outside_git() {
    let mut fixture = RepositoryFixture::new();
    let repository = fixture.directory.path().join("repo ' $(false); & space");
    fs::rename(&fixture.repository, &repository).expect("rename repository");
    fixture.repository = repository;
    let destination = fixture.directory.path().join("view ' $(false); & space");
    let binary = Path::new(env!("CARGO_BIN_EXE_riftri"));
    let path = std::env::join_paths(
        std::iter::once(binary.parent().expect("binary directory").to_path_buf()).chain(
            std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()),
        ),
    )
    .expect("test PATH");

    for status in ["needs-activation", "ready"] {
        let doctor = Command::new(binary)
            .arg("doctor")
            .arg(&fixture.repository)
            .arg("--destination")
            .arg(&destination)
            .arg("--json")
            .current_dir(fixture.directory.path())
            .output()
            .expect("run doctor outside Git");
        assert!(
            doctor.status.success(),
            "{}",
            String::from_utf8_lossy(&doctor.stderr)
        );
        let report: serde_json::Value =
            serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
        let readiness = &report["destination_readiness"];
        assert_eq!(readiness["status"], status);
        let command = readiness["next_command"].as_str().expect("next command");
        let output = Command::new("sh")
            .args(["-c", command])
            .env("PATH", &path)
            .current_dir(fixture.directory.path())
            .output()
            .expect("run suggested command outside Git");
        assert!(
            output.status.success(),
            "{command}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    assert_eq!(
        fs::read(destination.join("tracked.txt")).expect("read worktree file"),
        b"tracked\n"
    );
    assert_eq!(
        git(&destination, &["rev-parse", "HEAD"]).stdout,
        git(&fixture.repository, &["rev-parse", "HEAD"]).stdout
    );
    let status = git(&destination, &["status", "--porcelain=v1"]);
    assert!(status.status.success());
    assert!(status.stdout.is_empty());
}

#[test]
fn doctor_accepts_deterministic_in_tree_attributes() {
    let fixture = RepositoryFixture::new();
    fs::write(
        fixture.repository.join(".gitattributes"),
        "* text=auto\n*.txt text eol=lf\n*.bin binary\n",
    )
    .expect("write deterministic attributes");
    fs::write(fixture.repository.join("payload.bin"), b"binary\0payload\n")
        .expect("write binary fixture");
    assert!(
        git(
            &fixture.repository,
            &["add", "--", ".gitattributes", "payload.bin"]
        )
        .status
        .success()
    );
    assert!(
        git(
            &fixture.repository,
            &["commit", "--quiet", "-m", "add deterministic attributes"]
        )
        .status
        .success()
    );

    let doctor = riftri(&fixture.repository, &["doctor", "--json"]);
    assert!(
        doctor.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
    let compatibility = &report["repository_compatibility"]["value"];
    assert_eq!(compatibility["compatible"], true);
    assert_eq!(compatibility["blockers"], serde_json::json!([]));
    assert!(!fixture.repository.join(".git/riftri").exists());
}

#[test]
fn doctor_json_lists_every_detected_checkout_blocker() {
    let fixture = RepositoryFixture::new();
    fs::write(
        fixture.repository.join(".gitattributes"),
        "*.txt filter=lfs\n",
    )
    .expect("write attributes");
    fs::write(
        fixture.repository.join(".gitmodules"),
        "[submodule \"dependency\"]\n\tpath = dependency\n\turl = ../dependency\n",
    )
    .expect("write submodule metadata");
    assert!(
        git(
            &fixture.repository,
            &["add", "--", ".gitattributes", ".gitmodules"]
        )
        .status
        .success()
    );
    assert!(
        git(
            &fixture.repository,
            &["commit", "--quiet", "-m", "add checkout inputs"]
        )
        .status
        .success()
    );
    assert!(
        git(
            &fixture.repository,
            &["config", "core.sparseCheckout", "true"]
        )
        .status
        .success()
    );

    let doctor = riftri(&fixture.repository, &["doctor", "--json"]);
    assert!(
        doctor.status.success(),
        "doctor failed: {}",
        String::from_utf8_lossy(&doctor.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&doctor.stdout).expect("parse doctor JSON");
    let compatibility = &report["repository_compatibility"]["value"];
    assert_eq!(compatibility["compatible"], false);
    let blocker_kinds = compatibility["blockers"]
        .as_array()
        .expect("compatibility blockers")
        .iter()
        .map(|blocker| blocker["kind"].as_str().expect("blocker kind"))
        .collect::<Vec<_>>();
    assert!(blocker_kinds.contains(&"in-tree-attributes"));
    assert!(blocker_kinds.contains(&"submodules"));
    assert!(blocker_kinds.contains(&"sparse-checkout"));
    assert!(!fixture.repository.join(".git/riftri").exists());
}

#[test]
fn status_and_repair_explain_an_empty_lifecycle() {
    let fixture = RepositoryFixture::new();

    let status = riftri(&fixture.repository, &["status"]);
    assert!(
        status.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let status_output = String::from_utf8_lossy(&status.stdout);
    assert!(status_output.contains("Active views: 0"));
    assert!(status_output.contains("Pending adds: 0"));
    assert!(status_output.contains("Pending removals: 0"));
    assert!(status_output.contains("Retained bases: 0"));
    assert!(status_output.contains("State issues: 0"));
    assert!(status_output.contains("Total filesystem-accounted allocated: 0 bytes"));
    assert!(status_output.contains(
        "may count shared COW blocks more than once; it is not exclusive physical disk use"
    ));

    #[cfg(target_os = "macos")]
    {
        let gc = riftri(&fixture.repository, &["gc"]);
        assert!(
            gc.status.success(),
            "gc plan failed: {}",
            String::from_utf8_lossy(&gc.stderr)
        );
        let gc_output = String::from_utf8_lossy(&gc.stdout);
        assert!(gc_output.contains("Removed filesystem-accounted allocated: 0 bytes"));
        assert!(gc_output.contains("Physical-sharing proof: use the platform volume-delta"));
    }

    let repair = riftri(&fixture.repository, &["repair"]);
    assert!(
        repair.status.success(),
        "repair failed: {}",
        String::from_utf8_lossy(&repair.stderr)
    );
    let repair_output = String::from_utf8_lossy(&repair.stdout);
    assert!(repair_output.contains("Scanned operations: 0"));
    assert!(repair_output.contains("No journaled operation needs manual attention"));
}

#[test]
fn status_reports_a_malformed_journal_but_repair_fails_closed() {
    let fixture = RepositoryFixture::new();
    let state = fixture.directory.path().join("malformed-state");
    let journal = state.join("operations/corrupt.json");
    fs::create_dir_all(journal.parent().expect("journal parent"))
        .expect("create journal directory");
    fs::write(&journal, b"{not-json\n").expect("write malformed journal");
    let reported_journal = fs::canonicalize(&journal).expect("resolve malformed journal");

    let status = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["status", "--state-dir"])
        .arg(&state)
        .current_dir(&fixture.repository)
        .output()
        .expect("run status");
    assert!(
        status.status.success(),
        "status failed: {}",
        String::from_utf8_lossy(&status.stderr)
    );
    let output = String::from_utf8_lossy(&status.stdout);
    assert!(output.contains(reported_journal.to_string_lossy().as_ref()));
    assert!(output.contains("malformed durable operation journal"));

    let repair = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["repair", "--state-dir"])
        .arg(&state)
        .current_dir(&fixture.repository)
        .output()
        .expect("run repair");
    assert!(!repair.status.success());
    assert_eq!(fs::read(journal).expect("journal remains"), b"{not-json\n");
}

#[test]
fn exec_delegates_normal_git_to_the_real_executable() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let direct = git(&fixture.repository, &["rev-parse", "--show-toplevel"]);
    let output = riftri(
        &fixture.repository,
        &["exec", "--", "git", "rev-parse", "--show-toplevel"],
    );
    assert!(
        output.status.success(),
        "scoped Git failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, direct.stdout);
    assert_eq!(output.stderr, direct.stderr);

    let direct_failure = git(
        &fixture.repository,
        &["rev-parse", "--verify", "refs/heads/does-not-exist"],
    );
    let scoped_failure = riftri(
        &fixture.repository,
        &[
            "exec",
            "--",
            "git",
            "rev-parse",
            "--verify",
            "refs/heads/does-not-exist",
        ],
    );
    assert_eq!(scoped_failure.status.code(), direct_failure.status.code());
    assert_eq!(scoped_failure.stdout, direct_failure.stdout);
    assert_eq!(scoped_failure.stderr, direct_failure.stderr);
}

/// Where Git cannot enter `-C` or open `--git-dir`, the shim used to answer
/// with Riftri's own inspection error and exit code instead of Git's.
#[test]
fn exec_leaves_unopenable_repositories_to_git() {
    let directory = writable_tempdir().expect("fixture directory");
    fs::write(directory.path().join("file"), "").expect("write regular file");

    for arguments in [
        &["-C", "missing", "rm", "x"][..],
        &["-C", "missing", "mv", "a", "b"][..],
        &["-C", "missing", "definitely-not-a-command"][..],
        &["-C", "file", "rm", "x"][..],
        &["--git-dir=missing", "worktree"][..],
        &["--git-dir=missing", "worktree", "list"][..],
        &["--git-dir=missing", "worktree", "add", "../view"][..],
    ] {
        let direct = git(directory.path(), arguments);
        let scoped = riftri(
            directory.path(),
            &[&["exec", "--", "git"], arguments].concat(),
        );
        assert!(
            direct.status.code().is_some_and(|code| code != 0),
            "{arguments:?}"
        );
        assert!(!direct.stderr.is_empty(), "{arguments:?}");
        assert_eq!(scoped.status.code(), direct.status.code(), "{arguments:?}");
        assert_eq!(scoped.stdout, direct.stdout, "{arguments:?}");
        assert_eq!(scoped.stderr, direct.stderr, "{arguments:?}");
    }
}

/// Regression test: evaluating shell deactivation inside a `riftri exec`
/// session used to leave the process-scoped shim first on `PATH` with its
/// delegation environment stripped, so `git --version` answered as Riftri and
/// ordinary commands like `git log` failed. Deactivation must remove the
/// process-scoped shim entry too, restoring the real Git for the rest of the
/// session.
#[cfg(unix)]
#[test]
fn deactivation_inside_exec_restores_real_git_for_the_rest_of_the_session() {
    let fixture = RepositoryFixture::new();
    let cache = tempdir().expect("shell shim cache");
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "sh",
            "-c",
            "eval \"$(\"$RIFTRI_TEST_BIN\" shell deactivate sh)\"\n\
             git --version\n\
             git log -1 --format=%s\n\
             printf 'scope=%s\\n' \"${RIFTRI_PROCESS_SHIM_DIR-unset}\"\n\
             case :$PATH: in *riftri-git-shim-*) printf 'shim=retained\\n' ;; *) printf 'shim=removed\\n' ;; esac",
        ])
        .env("RIFTRI_TEST_BIN", env!("CARGO_BIN_EXE_riftri"))
        .env("RIFTRI_CACHE_DIR", cache.path())
        .current_dir(&fixture.repository)
        .output()
        .expect("deactivate inside riftri exec");

    assert!(
        output.status.success(),
        "deactivated exec session failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 session output");
    assert!(
        stdout.contains("git version"),
        "git --version did not reach the real Git: {stdout}"
    );
    assert!(
        !stdout.contains("riftri "),
        "the Riftri CLI answered a Git command: {stdout}"
    );
    assert!(
        stdout.contains("initial"),
        "git log did not reach the real Git: {stdout}"
    );
    assert!(stdout.contains("scope=unset"), "{stdout}");
    assert!(stdout.contains("shim=removed"), "{stdout}");
}

/// Fail-safe guard: even when the shim's environment is stripped without a
/// proper deactivation — so the shim stays first on `PATH` — a `git`-named
/// invocation must delegate to the real Git instead of answering as Riftri.
#[cfg(unix)]
#[test]
fn exec_shim_delegates_to_real_git_when_its_environment_is_stripped() {
    let fixture = RepositoryFixture::new();
    for stripped in [
        "RIFTRI_SHIM_ACTIVE RIFTRI_REAL_GIT",
        "RIFTRI_SHIM_ACTIVE RIFTRI_REAL_GIT RIFTRI_PROCESS_SHIM_DIR",
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args([
                "exec",
                "--",
                "sh",
                "-c",
                &format!(
                    "unset {stripped}\n\
                     git --version\n\
                     git log -1 --format=%s"
                ),
            ])
            .current_dir(&fixture.repository)
            .output()
            .expect("run stripped-environment shim");

        assert!(
            output.status.success(),
            "stripped shim failed ({stripped}): {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("UTF-8 session output");
        assert!(
            stdout.contains("git version"),
            "stripped shim answered as Riftri ({stripped}): {stdout}"
        );
        assert!(
            stdout.contains("initial"),
            "stripped shim broke git log ({stripped}): {stdout}"
        );
    }
}

#[test]
fn exec_binds_any_command_to_an_exact_git_worktree() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("bound-view");
    assert!(
        git(
            &fixture.repository,
            &[
                "worktree",
                "add",
                "-b",
                "feature/bound-command",
                destination.to_str().expect("UTF-8 fixture path"),
                "HEAD",
            ],
        )
        .status
        .success()
    );

    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--worktree"])
        .arg(&destination)
        .args(["--", "git", "rev-parse", "--show-toplevel"])
        .current_dir(fixture.directory.path())
        .output()
        .expect("run a generic command in a bound worktree");

    assert!(
        output.status.success(),
        "worktree-bound command failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let reported = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
    assert_eq!(
        reported.canonicalize().expect("canonical reported root"),
        destination
            .canonicalize()
            .expect("canonical bound worktree")
    );
}

#[test]
fn exec_rejects_a_binding_below_the_worktree_root() {
    let fixture = RepositoryFixture::new();
    let nested = fixture.repository.join("nested");
    fs::create_dir(&nested).expect("create nested directory");

    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--worktree"])
        .arg(&nested)
        .args(["--", "git", "rev-parse", "--show-toplevel"])
        .current_dir(fixture.directory.path())
        .output()
        .expect("reject an inexact worktree binding");

    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr)
            .contains("--worktree must name the exact Git worktree root")
    );
}

#[cfg(target_os = "macos")]
#[test]
fn bound_exec_keeps_optimized_git_interception_active() {
    let fixture = RepositoryFixture::new();
    let bound = fixture.directory.path().join("bound-agent");
    let optimized = fixture.directory.path().join("bound-created-view");
    assert!(
        git(
            &fixture.repository,
            &[
                "worktree",
                "add",
                "-b",
                "feature/bound-agent",
                bound.to_str().expect("UTF-8 fixture path"),
                "HEAD",
            ],
        )
        .status
        .success()
    );
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--worktree"])
        .arg(&bound)
        .args(["--", "git", "worktree", "add", "-b", "feature/from-bound"])
        .arg(&optimized)
        .arg("HEAD")
        .current_dir(fixture.directory.path())
        .output()
        .expect("create optimized worktree from a bound process");

    assert!(
        output.status.success(),
        "bound optimized add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("optimized APFS worktree"));
    assert!(
        git(&optimized, &["status", "--porcelain=v1"])
            .stdout
            .is_empty()
    );
    assert!(fixture.repository.join(".git/riftri/operations").is_dir());
}

#[test]
fn exec_leaves_worktree_add_untouched_for_a_disabled_repository() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("ordinary-view");

    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/ordinary",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("run ordinary Git worktree add");

    assert!(
        output.status.success(),
        "ordinary add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fixture.repository.join(".git/riftri").exists());
    assert!(
        git(&destination, &["status", "--porcelain=v1"])
            .stdout
            .is_empty()
    );
}

#[cfg(unix)]
#[test]
fn shell_hook_places_a_durable_riftri_git_shim_first_on_path() {
    let cache = tempdir().expect("shell hook cache");
    let cache_root = cache.path().join("cache with ' quote");
    let output = fresh_shell_command(env!("CARGO_BIN_EXE_riftri"))
        .args(["shell", "hook", "sh"])
        .env("RIFTRI_CACHE_DIR", &cache_root)
        .output()
        .expect("render shell hook");

    assert!(
        output.status.success(),
        "shell hook failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let hook = String::from_utf8(output.stdout).expect("UTF-8 shell hook");
    let repeated = fresh_shell_command(env!("CARGO_BIN_EXE_riftri"))
        .args(["shell", "hook", "sh"])
        .env("RIFTRI_CACHE_DIR", &cache_root)
        .output()
        .expect("render shell hook again");
    assert!(
        repeated.status.success(),
        "repeated shell hook failed: {}",
        String::from_utf8_lossy(&repeated.stderr)
    );
    let shell = fresh_shell_command("sh")
        .args(["-c", &format!("{hook}\ncommand -v git")])
        .output()
        .expect("evaluate shell hook");
    assert!(
        shell.status.success(),
        "shell hook evaluation failed: {}",
        String::from_utf8_lossy(&shell.stderr)
    );
    let shim = cache_root.join("shims/v1/git");
    assert_eq!(
        PathBuf::from(String::from_utf8(shell.stdout).unwrap().trim()),
        shim
    );
    assert!(
        fs::symlink_metadata(shim)
            .expect("installed Git shim")
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::metadata(cache_root.join("shims/v1"))
            .expect("private shim directory")
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
}

#[cfg(unix)]
#[test]
fn shell_hook_rejects_a_symlinked_shim_directory() {
    let cache = tempdir().expect("shell hook cache");
    let cache_root = cache.path().join("cache");
    let outside = cache.path().join("outside");
    fs::create_dir_all(cache_root.join("shims")).expect("create cache parent");
    fs::create_dir(&outside).expect("create outside directory");
    fs::write(outside.join("git"), "protected\n").expect("write protected Git file");
    std::os::unix::fs::symlink(&outside, cache_root.join("shims/v1"))
        .expect("symlink shim directory");

    let output = fresh_shell_command(env!("CARGO_BIN_EXE_riftri"))
        .args(["shell", "hook", "sh"])
        .env("RIFTRI_CACHE_DIR", &cache_root)
        .output()
        .expect("render shell hook");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("real directory"));
    assert_eq!(
        fs::read_to_string(outside.join("git")).expect("read protected Git file"),
        "protected\n"
    );
}

#[cfg(unix)]
#[test]
fn shell_status_explains_global_scope_and_deactivation_restores_git() {
    let fixture = RepositoryFixture::new();
    let cache = tempfile::Builder::new()
        .prefix("riftri-tools-")
        .tempdir()
        .expect("shell hook cache");
    std::os::unix::fs::symlink(real_git::real_git(), cache.path().join("git"))
        .expect("link fixture Git");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let binary = env!("CARGO_BIN_EXE_riftri");
    let output = fresh_shell_command("sh")
        .args([
            "-ec",
            "export PATH=\"$RIFTRI_CACHE_DIR:$PATH\"\n\
             original_git=$RIFTRI_CACHE_DIR/git\n\
             eval \"$(\"$RIFTRI_TEST_BIN\" shell hook sh)\"\n\
             \"$RIFTRI_TEST_BIN\" shell status \"$RIFTRI_TEST_REPOSITORY\"\n\
             PATH=$PATH:$RIFTRI_CACHE_DIR/shims/v1; export PATH\n\
             eval \"$(\"$RIFTRI_TEST_BIN\" shell deactivate sh)\"\n\
             case :$PATH: in *:$RIFTRI_CACHE_DIR/shims/v1:*) exit 43 ;; esac\n\
             printf 'marker=%s\\n' \"${RIFTRI_SHIM_ACTIVE-unset}\"\n\
             printf 'real_git=%s\\n' \"${RIFTRI_REAL_GIT-unset}\"\n\
             restored_git=$(command -v git)\n\
             if [ \"$restored_git\" != \"$original_git\" ]; then\n\
                 printf 'expected Git at %s after deactivation, found %s\\n' \"$original_git\" \"$restored_git\" >&2\n\
                 exit 1\n\
             fi",
        ])
        .env("RIFTRI_TEST_BIN", binary)
        .env("RIFTRI_TEST_REPOSITORY", &fixture.repository)
        .env("RIFTRI_CACHE_DIR", cache.path())
        .output()
        .expect("activate, inspect, and deactivate shell hook");

    assert!(
        output.status.success(),
        "shell lifecycle failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8(output.stdout).expect("UTF-8 shell output");
    assert!(stdout.contains("Shell interception: active"));
    assert!(stdout.contains("every new shell too only if you added the hook to your profile"));
    assert!(stdout.contains("Repository optimization: enabled"));
    assert!(stdout.contains("Effective optimized interception: active"));
    assert!(stdout.contains("marker=unset"));
    assert!(stdout.contains("real_git=unset"));
}

#[cfg(unix)]
#[test]
fn shell_status_reports_bypass_without_deactivating_the_hook() {
    let fixture = RepositoryFixture::new();
    let cache = tempdir().expect("shell hook cache");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    for (bypass, effective) in [
        ("1", "inactive"),
        ("TrUe", "inactive"),
        ("YES", "inactive"),
        ("0", "active"),
        ("false", "active"),
        ("", "active"),
    ] {
        let output = fresh_shell_command("sh")
            .args([
                "-ec",
                "eval \"$(\"$RIFTRI_TEST_BIN\" shell hook sh)\"\n\
                 \"$RIFTRI_TEST_BIN\" shell status",
            ])
            .current_dir(&fixture.repository)
            .env("RIFTRI_TEST_BIN", env!("CARGO_BIN_EXE_riftri"))
            .env("RIFTRI_CACHE_DIR", cache.path())
            .env("RIFTRI_BYPASS", bypass)
            .output()
            .expect("inspect hooked shell with bypass");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("UTF-8 shell output");
        assert!(stdout.contains("Shell interception: active"), "{stdout}");
        assert!(
            stdout.contains(&format!("Effective optimized interception: {effective}")),
            "RIFTRI_BYPASS={bypass}: {stdout}"
        );
        if effective == "inactive" {
            assert!(stdout.contains("RIFTRI_BYPASS"), "{stdout}");
        }
    }
}

#[cfg(unix)]
#[test]
fn shell_hook_leaves_disabled_repository_adds_with_real_git() {
    let fixture = RepositoryFixture::new();
    let cache = tempdir().expect("shell hook cache");
    let destination = fixture.directory.path().join("ordinary-shell-view");
    let output = fresh_shell_command("sh")
        .args([
            "-c",
            "eval \"$(\"$RIFTRI_TEST_BIN\" shell hook sh)\"\n\
             git worktree add -b feature/ordinary-shell \"$RIFTRI_TEST_DESTINATION\" HEAD",
        ])
        .current_dir(&fixture.repository)
        .env("RIFTRI_TEST_BIN", env!("CARGO_BIN_EXE_riftri"))
        .env("RIFTRI_TEST_DESTINATION", &destination)
        .env("RIFTRI_CACHE_DIR", cache.path())
        .output()
        .expect("run normal Git through shell hook");

    assert!(
        output.status.success(),
        "ordinary add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!fixture.repository.join(".git/riftri").exists());
    assert!(
        git(&destination, &["status", "--porcelain=v1"])
            .stdout
            .is_empty()
    );
}

#[cfg(target_os = "windows")]
#[test]
fn powershell_hook_is_session_scoped_idempotent_and_reversible() {
    use std::os::windows::process::CommandExt;

    // Changing the output code page affects every process sharing the console.
    const CREATE_NEW_CONSOLE: u32 = 0x10;

    let fixture = RepositoryFixture::new();
    let cache = Path::new("cache with '‘’‚‛ and 🌱");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let script = r#"
$ErrorActionPreference = 'Stop'
$encoding = [Text.Encoding]::GetEncoding([int]$env:RIFTRI_TEST_CODE_PAGE)
[Console]::OutputEncoding = $encoding
$hook = (& $env:RIFTRI_TEST_BIN shell hook powershell) -join [Environment]::NewLine
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Invoke-Expression $hook
Invoke-Expression $hook
$shimDirectory = Join-Path $env:RIFTRI_CACHE_DIR 'shims\v1'
$shimDirectory = (Resolve-Path $shimDirectory).Path
if (-not $shimDirectory.Equals(($env:PATH -split ';')[0])) { exit 46 }
$shim = Join-Path $shimDirectory 'git.exe'
$matches = @($env:PATH -split ';' | Where-Object { $_ -eq $shimDirectory }).Count
if ($matches -ne 1) { exit 41 }
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
Write-Output "shim=$((Get-Command git -CommandType Application).Source)"
& powershell.exe -NoLogo -NoProfile -NonInteractive -Command 'git --version; exit $LASTEXITCODE'
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Set-Location $env:RIFTRI_TEST_REPOSITORY
& $env:RIFTRI_TEST_BIN shell status $env:RIFTRI_TEST_REPOSITORY
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
[Console]::OutputEncoding = $encoding
$deactivate = (& $env:RIFTRI_TEST_BIN shell deactivate powershell) -join [Environment]::NewLine
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
Invoke-Expression $deactivate
if (($env:PATH -split ';') -contains $shimDirectory) { exit 47 }
if (Test-Path Env:RIFTRI_SHIM_ACTIVE) { exit 42 }
if (Test-Path Env:RIFTRI_REAL_GIT) { exit 43 }
if (Test-Path Env:RIFTRI_SHELL_SHIM_DIR) { exit 45 }
if ((Get-Command git -CommandType Application).Source -eq $shim) { exit 44 }
Write-Output 'deactivated=true'
"#;
    for code_page in ["65001", "437"] {
        let output = fresh_shell_command("powershell.exe")
            .creation_flags(CREATE_NEW_CONSOLE)
            .args([
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                script,
            ])
            .current_dir(fixture.directory.path())
            .env("RIFTRI_TEST_BIN", env!("CARGO_BIN_EXE_riftri"))
            .env("RIFTRI_TEST_REPOSITORY", &fixture.repository)
            .env("RIFTRI_CACHE_DIR", cache)
            .env("RIFTRI_TEST_CODE_PAGE", code_page)
            .output()
            .expect("activate, inspect, and deactivate PowerShell hook");

        assert!(
            output.status.success(),
            "PowerShell lifecycle with code page {code_page} failed with {:?}: {}\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let stdout = String::from_utf8(output.stdout).expect("UTF-8 PowerShell output");
        assert!(stdout.contains("shim="));
        assert!(stdout.contains("shims\\v1\\git.exe"));
        assert!(stdout.contains("git version "));
        assert!(stdout.contains("Shell interception: active"));
        assert!(stdout.contains("Repository optimization: enabled"));
        assert!(stdout.contains("Effective optimized interception: active"));
        assert!(stdout.contains("deactivated=true"));
    }
}

#[cfg(target_os = "windows")]
#[test]
fn powershell_hook_keeps_an_identical_shim_and_replaces_a_different_one() {
    use std::io::{BufRead, BufReader, Write};
    use std::process::Stdio;
    use std::time::{Duration, SystemTime};

    let fixture = RepositoryFixture::new();
    let cache = tempfile::tempdir().expect("PowerShell hook cache");
    let binary = fs::read(env!("CARGO_BIN_EXE_riftri")).expect("read Riftri binary");
    let shim = cache.path().join("shims").join("v1").join("git.exe");
    let evaluate_hook = || {
        let output = fresh_shell_command(env!("CARGO_BIN_EXE_riftri"))
            .args(["shell", "hook", "powershell"])
            .current_dir(fixture.directory.path())
            .env("RIFTRI_CACHE_DIR", cache.path())
            .output()
            .expect("run PowerShell hook");
        assert!(
            output.status.success(),
            "PowerShell hook failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).expect("UTF-8 PowerShell hook")
    };

    let hook = evaluate_hook();
    assert_eq!(fs::read(&shim).expect("read installed shim"), binary);

    // A rewrite would replace the shim with a freshly written file, so a
    // sentinel modification time survives only when the hook leaves it alone.
    let sentinel = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
    let set_sentinel = || {
        fs::File::options()
            .write(true)
            .open(&shim)
            .expect("open shim for timestamp")
            .set_modified(sentinel)
            .expect("set shim sentinel timestamp");
    };
    let modified = || {
        fs::metadata(&shim)
            .expect("inspect shim")
            .modified()
            .expect("shim modification time")
    };
    set_sentinel();
    evaluate_hook();
    assert_eq!(modified(), sentinel, "identical shim was rewritten");
    assert_eq!(fs::read(&shim).expect("read kept shim"), binary);

    let mut same_length = binary.clone();
    *same_length.last_mut().expect("nonempty binary") ^= 1;
    fs::write(&shim, &same_length).expect("write same-length foreign shim");
    evaluate_hook();
    assert_eq!(fs::read(&shim).expect("read replaced shim"), binary);

    fs::write(&shim, b"not riftri").expect("write short foreign shim");
    evaluate_hook();
    assert_eq!(fs::read(&shim).expect("read replaced shim"), binary);

    // Another session may still be running the shim when a new one starts.
    let real_git = hook
        .lines()
        .find_map(|line| line.strip_prefix("$env:RIFTRI_REAL_GIT = '"))
        .and_then(|value| value.strip_suffix('\''))
        .map(|value| value.replace("''", "'"))
        .expect("hook records the real Git");
    // Windows refuses write opens of a running image, so stamp it first.
    set_sentinel();
    let mut running = fresh_shell_command(&shim)
        .args(["cat-file", "--batch-check"])
        .current_dir(&fixture.repository)
        .env("RIFTRI_SHIM_ACTIVE", "1")
        .env("RIFTRI_REAL_GIT", &real_git)
        .env(
            "RIFTRI_SHELL_SHIM_DIR",
            shim.parent().expect("shim directory"),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("start shim");
    let mut stdin = running.stdin.take().expect("shim stdin");
    let mut stdout = BufReader::new(running.stdout.take().expect("shim stdout"));
    writeln!(stdin, "HEAD").expect("send cat-file request");
    stdin.flush().expect("flush cat-file request");
    let mut response = String::new();
    stdout
        .read_line(&mut response)
        .expect("read cat-file response");
    assert!(
        response.contains(" commit "),
        "unexpected response: {response}"
    );

    evaluate_hook();
    assert_eq!(modified(), sentinel, "running identical shim was rewritten");

    drop(stdin);
    assert!(running.wait().expect("wait for shim").success());
}

#[test]
fn enabled_unsupported_add_fails_without_falling_back() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("unsupported-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "add"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("run unsupported enabled add");

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("requires an existing local branch"));
    assert!(!destination.exists());
    assert!(!fixture.repository.join(".git/riftri").exists());
}

/// The example command in every row of the refused-forms table in
/// `docs/global-activation.md`, split on whitespace.
fn documented_refused_adds() -> Vec<Vec<String>> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("docs/global-activation.md");
    let text = fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()));
    let table = text
        .lines()
        .skip_while(|line| !line.starts_with("| Refused form |"))
        .skip(2)
        .take_while(|line| line.starts_with('|'));
    table
        .map(|row| {
            let example = row
                .split('|')
                .nth(2)
                .unwrap_or_else(|| panic!("row has no example column: {row}"))
                .trim();
            let command = example
                .strip_prefix('`')
                .and_then(|example| example.strip_suffix('`'))
                .unwrap_or_else(|| panic!("example is not one backticked command: {row}"));
            command.split_whitespace().map(str::to_owned).collect()
        })
        .collect()
}

#[test]
fn documented_refused_worktree_add_forms_are_refused_by_the_shim() {
    let commands = documented_refused_adds();
    // Deleting a row must fail this test rather than shrink what it checks.
    assert!(
        commands.len() >= 18,
        "expected at least 18 refused rows, found {}",
        commands.len()
    );

    let fixture = RepositoryFixture::new();
    fs::write(fixture.repository.join("tracked.txt"), "second\n").expect("edit tracked file");
    for arguments in [
        &["commit", "--quiet", "-am", "second"][..],
        &["tag", "v1"][..],
        &["update-ref", "refs/remotes/origin/feature", "HEAD"][..],
    ] {
        assert!(git(&fixture.repository, arguments).status.success());
    }
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let destination = fixture.repository.join("view");

    for command in &commands {
        assert_eq!(
            command.first().map(String::as_str),
            Some("git"),
            "example must be a git command: {command:?}"
        );
        assert!(
            command.iter().any(|word| word == "view"),
            "example must create `view`: {command:?}"
        );
        let output = fresh_shell_command(env!("CARGO_BIN_EXE_riftri"))
            .arg("exec")
            .arg("--")
            .args(command)
            .current_dir(&fixture.repository)
            .output()
            .expect("run documented refused add");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(
            output.status.code(),
            Some(1),
            "{command:?} should be refused with exit 1; stderr: {stderr}"
        );
        assert!(
            stderr.contains("unsupported enabled Git worktree command"),
            "{command:?} refused for another reason: {stderr}"
        );
        assert!(!destination.exists(), "{command:?} created {destination:?}");
    }

    let worktrees = git(&fixture.repository, &["worktree", "list", "--porcelain"]);
    assert_eq!(
        String::from_utf8_lossy(&worktrees.stdout)
            .lines()
            .filter(|line| line.starts_with("worktree "))
            .count(),
        1,
        "a refused add registered a worktree"
    );
    assert!(!fixture.repository.join(".git/riftri").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn exec_routes_enabled_git_worktree_add_through_apfs() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("optimized-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/enabled",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("run enabled Git worktree add");

    assert!(
        output.status.success(),
        "enabled add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("optimized APFS worktree"));
    assert!(
        git(&destination, &["status", "--porcelain=v1"])
            .stdout
            .is_empty()
    );
    assert!(fixture.repository.join(".git/riftri/operations").is_dir());
}

#[cfg(target_os = "macos")]
#[test]
fn exec_routes_an_existing_branch_through_apfs() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("existing-branch-view");
    assert!(
        git(&fixture.repository, &["branch", "feature/existing"])
            .status
            .success()
    );
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "add"])
        .arg(&destination)
        .arg("feature/existing")
        .current_dir(&fixture.repository)
        .output()
        .expect("run existing-branch Git worktree add");

    assert!(
        output.status.success(),
        "existing-branch add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("optimized APFS worktree"));
    assert_eq!(
        String::from_utf8_lossy(&git(&destination, &["branch", "--show-current"]).stdout).trim(),
        "feature/existing"
    );
    assert!(
        git(&destination, &["status", "--porcelain=v1"])
            .stdout
            .is_empty()
    );
}

#[cfg(target_os = "macos")]
#[test]
fn exec_routes_clean_managed_git_worktree_removal_through_riftri() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("removed-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/removed",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add enabled worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );

    let removed = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "remove"])
        .arg(destination.file_name().expect("worktree basename"))
        .current_dir(&fixture.repository)
        .output()
        .expect("remove enabled worktree");

    assert!(
        removed.status.success(),
        "enabled removal failed: {}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(!destination.exists());
    assert!(fixture.repository.join(".git/riftri/removals").is_dir());

    let status = riftri(&fixture.repository, &["status", "--json"]);
    assert!(
        status.status.success(),
        "{}",
        String::from_utf8_lossy(&status.stderr)
    );
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).expect("parse status");
    assert_eq!(status["operations"]["active_views"], 0);
    assert_eq!(status["operations"]["completed_removals"], 1);
    assert_eq!(status["bases"][0]["reference_count"], 0);
    assert_eq!(status["diagnostic_issues"], serde_json::json!([]));
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_forced_removal_of_a_managed_view_is_journaled() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("guarded-remove-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/guarded-remove",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    fs::write(
        destination.join("tracked.txt"),
        "discarded tracked change\n",
    )
    .expect("write tracked change");
    fs::write(
        destination.join("untracked.txt"),
        "discarded untracked change\n",
    )
    .expect("write untracked change");

    let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "remove", "--force"])
        .arg(destination.file_name().expect("worktree basename"))
        .current_dir(&fixture.repository)
        .output()
        .expect("force-remove managed worktree");

    assert!(
        removal.status.success(),
        "{}",
        String::from_utf8_lossy(&removal.stderr)
    );
    assert!(!destination.exists());
    let journals = fs::read_dir(fixture.repository.join(".git/riftri/removals"))
        .expect("read removal journals")
        .map(|entry| entry.expect("journal entry").path())
        .collect::<Vec<_>>();
    assert_eq!(journals.len(), 1);
    let journal: serde_json::Value =
        serde_json::from_slice(&fs::read(&journals[0]).expect("read removal journal"))
            .expect("parse removal journal");
    assert_eq!(journal["force"], true);
    assert_eq!(
        journal["force_snapshot"]
            .as_str()
            .expect("force snapshot")
            .len(),
        64
    );
}

/// Git reads `--end-of-options` like `--`, so `git worktree remove
/// --end-of-options -scratch` names the managed view `-scratch`. It must take
/// the journaled removal instead of reaching real Git.
#[cfg(target_os = "macos")]
#[test]
fn enabled_removal_after_end_of_options_is_journaled() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("-scratch");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/scratch",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );

    let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "remove",
            "--end-of-options",
            "-scratch",
        ])
        .current_dir(&fixture.repository)
        .output()
        .expect("remove managed worktree");

    assert!(
        removal.status.success(),
        "{}",
        String::from_utf8_lossy(&removal.stderr)
    );
    assert!(!destination.exists());
    let history = riftri(&fixture.repository, &["history", "--json"]);
    assert!(
        history.status.success(),
        "{}",
        String::from_utf8_lossy(&history.stderr)
    );
    let history: serde_json::Value =
        serde_json::from_slice(&history.stdout).expect("parse history");
    assert_eq!(history["counts"]["pending"], 0);
    assert_eq!(history["counts"]["removed"], 1);
    let status = riftri(&fixture.repository, &["status", "--json"]);
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).expect("parse status");
    assert_eq!(status["operations"]["pending_removals"], 0);
    assert_eq!(status["operations"]["completed_removals"], 1);
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_forced_removal_of_a_missing_managed_view_fails_closed() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("missing-guarded-remove-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/missing-guarded-remove",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    fs::remove_dir_all(&destination).expect("simulate a missing managed worktree view");

    let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "remove", "--force"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("guard forced removal of missing managed worktree");

    assert!(!removal.status.success());
    // The refusal must lead somewhere: the view's add journal is still active
    // and holds its immutable base, and `riftri repair` is what retires it.
    // This used to be a bare `resolve worktree destination` I/O error.
    let stderr = String::from_utf8_lossy(&removal.stderr);
    assert!(
        stderr.contains("no longer exists") && stderr.contains("riftri repair"),
        "{stderr}"
    );
    let inventory = git(&fixture.repository, &["worktree", "list", "--porcelain"]);
    assert!(inventory.status.success());
    assert!(
        String::from_utf8_lossy(&inventory.stdout).contains(destination.to_string_lossy().as_ref()),
        "managed worktree registration was removed outside the Riftri journal"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_git_directory_options_cannot_bypass_managed_removal_guard() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("global-option-guarded-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/global-option-guard",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );

    let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "--git-dir=.git",
            "--work-tree=.",
            "worktree",
            "remove",
            "--force",
        ])
        .arg(destination.file_name().expect("worktree basename"))
        .current_dir(&fixture.repository)
        .output()
        .expect("guard globally configured managed removal");

    assert!(!removal.status.success());
    assert!(String::from_utf8_lossy(&removal.stderr).contains("managed Riftri worktree"));
    assert!(destination.is_dir());
    assert!(
        git(&destination, &["status", "--porcelain=v1"])
            .stdout
            .is_empty()
    );

    let other = RepositoryFixture::new();
    assert!(riftri(&other.repository, &["enable"]).status.success());
    for options in [
        &["--git-dir=.git"][..],
        &["--git-dir", ".git"][..],
        &["--work-tree=."][..],
        &["--work-tree", "."][..],
    ] {
        let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git"])
            .args(options)
            .arg("-C")
            .arg(fixture.directory.path())
            .args(["-C", "repository", "worktree", "remove"])
            .arg(&destination)
            .current_dir(&other.repository)
            .output()
            .expect("guard removal after directory changes");

        assert!(
            !removal.status.success(),
            "{options:?} bypassed the managed removal guard"
        );
        assert!(String::from_utf8_lossy(&removal.stderr).contains("managed Riftri worktree"));
        assert!(destination.is_dir());
        let status = git(&destination, &["status", "--porcelain=v1"]);
        assert!(status.status.success());
        assert!(status.stdout.is_empty());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn work_tree_outside_the_repository_cannot_bypass_managed_lifecycle_guards() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("work-tree-guarded-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "add", "--detach"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    fs::write(destination.join("uncommitted.txt"), "uncommitted\n").expect("dirty the view");
    let other = RepositoryFixture::new();

    // Git still opens the repository found from the current directory, so
    // none of these work trees may decide whether the guard applies.
    for work_tree in [
        fixture.directory.path().join("missing"),
        fixture.repository.join("tracked.txt"),
        fixture.directory.path().to_path_buf(),
        other.repository.clone(),
    ] {
        let mut option = std::ffi::OsString::from("--work-tree=");
        option.push(&work_tree);
        let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git"])
            .arg(option)
            .args(["worktree", "remove", "--force"])
            .arg(&destination)
            .current_dir(&fixture.repository)
            .output()
            .expect("guard removal under a work tree elsewhere");

        assert!(
            !removal.status.success(),
            "--work-tree={} bypassed the managed removal guard",
            work_tree.display()
        );
        assert!(String::from_utf8_lossy(&removal.stderr).contains("managed Riftri worktree"));
        assert_eq!(
            fs::read(destination.join("uncommitted.txt")).expect("preserved uncommitted file"),
            b"uncommitted\n"
        );
    }

    // The environment spelling of the same option, pointed at a repository
    // that never enabled Riftri.
    for arguments in [
        &["remove", "--force", "../work-tree-guarded-view"][..],
        &["move", "../work-tree-guarded-view", "../moved-view"][..],
        &["prune"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git", "worktree"])
            .args(arguments)
            .env("GIT_WORK_TREE", &other.repository)
            .current_dir(&fixture.repository)
            .output()
            .expect("guard lifecycle under GIT_WORK_TREE");

        assert!(
            !output.status.success(),
            "GIT_WORK_TREE let {arguments:?} bypass the managed lifecycle guard"
        );
        assert!(String::from_utf8_lossy(&output.stderr).contains("GIT_WORK_TREE is set"));
        assert_eq!(
            fs::read(destination.join("uncommitted.txt")).expect("preserved uncommitted file"),
            b"uncommitted\n"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn git_directory_aliases_cannot_bypass_managed_removal_guard() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("git-dir-alias-guarded-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add", "--detach"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    fs::write(destination.join("untracked.txt"), "private\n").expect("dirty managed view");
    assert!(
        git(
            &fixture.repository,
            &["config", "alias.wtrm", "worktree remove --force"],
        )
        .status
        .success()
    );

    // Git reads the alias from the repository `--git-dir` names, wherever the
    // command runs, so the lookup must not stop at the current directory.
    // `--work-tree` moves the checked-out files, never the repository, so it
    // must not hide the alias either.
    for options in [
        &["--git-dir=repository/.git"][..],
        &["--git-dir", "repository/.git"][..],
        &["--git-dir=repository/.git", "--work-tree=."][..],
        &["--git-dir", "repository/.git", "--work-tree", "."][..],
    ] {
        let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git"])
            .args(options)
            .arg("wtrm")
            .arg(&destination)
            .current_dir(fixture.directory.path())
            .output()
            .expect("guard aliased removal through --git-dir");

        assert!(
            !removal.status.success(),
            "{options:?} hid the alias from the managed removal guard"
        );
        assert!(
            String::from_utf8_lossy(&removal.stderr).contains("managed Riftri worktree"),
            "{}",
            String::from_utf8_lossy(&removal.stderr)
        );
        assert!(destination.join("untracked.txt").is_file());
    }
}

/// Under `--git-dir` Git resolves a relative worktree path against the
/// directory it runs in. The shim resolved it against the worktree root it
/// derived from the Git directory, so from the parent directory
/// `git --git-dir=repository/.git worktree remove --force ./view` was checked
/// against a path that is not a worktree and reached real Git, which deleted
/// the managed view. Real Git is the oracle here: `git worktree lock` resolves
/// its argument exactly like `remove` and `move`, and changes no files.
#[cfg(target_os = "macos")]
#[test]
fn relative_worktree_paths_are_guarded_where_git_resolves_them() {
    let fixture = RepositoryFixture::new();
    let root = fixture.directory.path();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let managed = root.join("view");
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add", "--detach"])
        .arg(&managed)
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    fs::write(managed.join("untracked.txt"), "private\n").expect("dirty managed view");
    // An ordinary worktree with the same basename, so no unique suffix
    // decides and both Git and the shim fall back to the literal path.
    let ordinary = root.join("sub/view");
    fs::create_dir_all(root.join("sub/deep")).expect("create nested directories");
    assert!(
        git(
            &fixture.repository,
            &["worktree", "add", "--quiet", "--detach", "../sub/view"]
        )
        .status
        .success()
    );

    let git_resolves = |directory: &Path, globals: &[&str], selector: &str| {
        let lock = [globals, &["worktree", "lock", selector]].concat();
        assert!(git(directory, &lock).status.success(), "{lock:?}");
        let listing = git(&fixture.repository, &["worktree", "list", "--porcelain"]);
        let listing = String::from_utf8(listing.stdout).expect("UTF-8 worktree list");
        let locked = listing
            .split("\n\n")
            .find(|entry| entry.lines().any(|line| line.starts_with("locked")))
            .and_then(|entry| entry.lines().next())
            .and_then(|line| line.strip_prefix("worktree "))
            .map(PathBuf::from)
            .expect("one locked worktree");
        let unlock = [globals, &["worktree", "unlock", selector]].concat();
        assert!(git(directory, &unlock).status.success(), "{unlock:?}");
        fs::canonicalize(locked).expect("canonical worktree path")
    };
    let shim = |directory: &Path, globals: &[&str], command: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git"])
            .args(globals)
            .args(command)
            .current_dir(directory)
            .output()
            .expect("run Git through the shim")
    };
    let managed_canonical = fs::canonicalize(&managed).expect("canonical managed view");

    for (directory, globals, selector) in [
        (root, &["--git-dir=repository/.git"][..], "./view"),
        (root, &["--git-dir", "repository/.git"][..], "sub/../view"),
        (
            root,
            &["--git-dir=repository/.git", "--work-tree=repository"][..],
            "./view",
        ),
        (
            fixture.repository.as_path(),
            &["-C", "..", "--git-dir=repository/.git"][..],
            "./view",
        ),
        (
            root.join("sub").as_path(),
            &["--git-dir=../repository/.git"][..],
            "../view",
        ),
    ] {
        assert_eq!(
            git_resolves(directory, globals, selector),
            managed_canonical,
            "{globals:?} {selector}: Git does not resolve this to the managed view"
        );
        for command in [
            &["worktree", "remove", "--force", selector][..],
            &["worktree", "move", selector, "./moved"][..],
        ] {
            let refused = shim(directory, globals, command);
            assert!(
                !refused.status.success(),
                "{globals:?} {command:?} reached Git"
            );
            assert!(
                String::from_utf8_lossy(&refused.stderr).contains("managed Riftri worktree"),
                "{globals:?} {command:?}: {}",
                String::from_utf8_lossy(&refused.stderr)
            );
            assert!(managed.join("untracked.txt").is_file());
        }
    }

    // The same spelling from another directory names the ordinary worktree,
    // which stays ordinary Git, although from the repository root it would
    // name the managed view.
    let deep = root.join("sub/deep");
    let globals = &["--git-dir=../../repository/.git"][..];
    assert_eq!(
        git_resolves(&deep, globals, "../view"),
        fs::canonicalize(&ordinary).expect("canonical ordinary worktree")
    );
    let removed = shim(
        &deep,
        globals,
        &["worktree", "remove", "--force", "../view"],
    );
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(!ordinary.exists());
    assert!(managed.join("untracked.txt").is_file());
}

/// Riftri manages a bare repository's worktrees from its Git directory, but
/// the shim took a repository without a working-tree root for no repository
/// at all, so from there `git worktree remove --force <managed>` ran as
/// ordinary Git and deleted the view outside the removal journal.
#[cfg(target_os = "macos")]
#[test]
fn bare_repository_git_directory_cannot_bypass_managed_lifecycle_guards() {
    let fixture = RepositoryFixture::new();
    let root = fixture.directory.path();
    let bare = root.join("bare.git");
    assert!(
        git(
            root,
            &["clone", "--quiet", "--bare", "repository", "bare.git"]
        )
        .status
        .success()
    );
    assert!(
        git(&bare, &["config", "core.autocrlf", "false"])
            .status
            .success()
    );
    // `riftri enable` needs a working tree, so opt in from a linked one.
    assert!(
        git(&bare, &["worktree", "add", "--quiet", "../linked"])
            .status
            .success()
    );
    assert!(riftri(&root.join("linked"), &["enable"]).status.success());
    let shim = |directory: &Path, arguments: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git"])
            .args(arguments)
            .current_dir(directory)
            .output()
            .expect("run Git through the shim")
    };
    let managed = || {
        let listed = riftri(&bare, &["worktree", "list"]);
        assert!(listed.status.success());
        String::from_utf8(listed.stdout).expect("UTF-8 worktree list")
    };

    // An add from the bare directory is optimized, as `riftri worktree add`
    // already is there, so the view is managed.
    let added = shim(&bare, &["worktree", "add", "--detach", "../view"]);
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let view = root.join("view");
    assert!(managed().contains(view.to_str().expect("UTF-8 fixture path")));
    fs::write(view.join("untracked.txt"), "private\n").expect("dirty managed view");

    // Git's own dirty-worktree refusal still applies.
    assert!(
        !shim(&bare, &["worktree", "remove", "../view"])
            .status
            .success()
    );
    assert!(view.join("untracked.txt").is_file());

    // A move and a prune take their journals.
    let moved = shim(&bare, &["worktree", "move", "../view", "../moved"]);
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    let view = root.join("moved");
    assert!(view.join("untracked.txt").is_file());
    assert!(managed().contains(view.to_str().expect("UTF-8 fixture path")));
    assert!(shim(&bare, &["worktree", "prune"]).status.success());
    assert!(riftri(&bare, &["worktree", "prune"]).status.success());
    assert!(view.join("untracked.txt").is_file());

    // Forms the journal cannot reproduce are refused, from the bare
    // directory and through `--git-dir` from outside it.
    for (directory, arguments) in [
        (
            bare.as_path(),
            &[
                "-c",
                "core.quotePath=false",
                "worktree",
                "remove",
                "--force",
                "../moved",
            ][..],
        ),
        (
            bare.as_path(),
            &["worktree", "move", "--force", "../moved", "../again"][..],
        ),
        (
            root,
            &[
                "--git-dir=bare.git",
                "worktree",
                "remove",
                "--force",
                "moved",
            ][..],
        ),
        (
            root,
            &[
                "--git-dir=bare.git",
                "worktree",
                "remove",
                "--force",
                "./moved",
            ][..],
        ),
    ] {
        let refused = shim(directory, arguments);
        assert!(!refused.status.success(), "{arguments:?} was not refused");
        assert!(
            String::from_utf8_lossy(&refused.stderr).contains("managed Riftri worktree"),
            "{arguments:?}: {}",
            String::from_utf8_lossy(&refused.stderr)
        );
        assert!(view.join("untracked.txt").is_file());
    }

    // A forced removal is journaled, so Riftri still knows what became of
    // the view.
    let removed = shim(&bare, &["worktree", "remove", "--force", "../moved"]);
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(!view.exists());
    assert!(!managed().contains("outside Riftri"), "{}", managed());
}

#[cfg(target_os = "macos")]
#[test]
fn exec_path_cannot_bypass_managed_lifecycle_guards() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("exec-path-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add", "--detach"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let exec_path = git(&fixture.repository, &["--exec-path"]);
    assert!(exec_path.status.success());
    let option = format!(
        "--exec-path={}",
        String::from_utf8(exec_path.stdout)
            .expect("Git exec path")
            .trim()
    );
    for arguments in [
        vec!["remove", destination.to_str().unwrap()],
        vec!["move", destination.to_str().unwrap(), "../moved-view"],
        vec!["prune"],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git", &option, "worktree"])
            .args(&arguments)
            .current_dir(&fixture.repository)
            .output()
            .expect("guard lifecycle with exec path");
        assert!(
            !output.status.success(),
            "{arguments:?} bypassed the managed lifecycle guard"
        );
        assert_eq!(
            fs::read(destination.join("tracked.txt")).expect("preserved worktree"),
            b"tracked\n"
        );
    }
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_pathspec_options_cannot_bypass_managed_removal_guard() {
    for (index, option) in [
        "--literal-pathspecs",
        "--glob-pathspecs",
        "--noglob-pathspecs",
        "--icase-pathspecs",
    ]
    .into_iter()
    .enumerate()
    {
        let fixture = RepositoryFixture::new();
        let destination = fixture
            .directory
            .path()
            .join(format!("pathspec-option-guarded-view-{index}"));
        assert!(riftri(&fixture.repository, &["enable"]).status.success());
        let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args([
                "exec",
                "--",
                "git",
                "worktree",
                "add",
                "-b",
                &format!("feature/pathspec-option-guard-{index}"),
            ])
            .arg(&destination)
            .arg("HEAD")
            .current_dir(&fixture.repository)
            .output()
            .expect("add managed worktree");
        assert!(
            added.status.success(),
            "{}",
            String::from_utf8_lossy(&added.stderr)
        );

        let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git", option, "worktree", "remove", "--force"])
            .arg(&destination)
            .current_dir(&fixture.repository)
            .output()
            .expect("guard pathspec-configured managed removal");

        assert!(
            !removal.status.success(),
            "{option} bypassed the managed removal guard"
        );
        assert!(String::from_utf8_lossy(&removal.stderr).contains("managed Riftri worktree"));
        assert!(destination.is_dir());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn linked_worktree_git_directory_cannot_bypass_managed_removal_guard() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("linked-git-dir-guarded-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/linked-git-dir-guard",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    let git_directory = git(
        &destination,
        &["rev-parse", "--path-format=absolute", "--git-dir"],
    );
    assert!(git_directory.status.success());
    let git_directory = PathBuf::from(
        String::from_utf8(git_directory.stdout)
            .expect("UTF-8 fixture Git directory")
            .trim_end(),
    );

    let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "--git-dir"])
        .arg(&git_directory)
        .args(["worktree", "remove", "--force"])
        .arg(&destination)
        .current_dir(fixture.directory.path())
        .output()
        .expect("guard linked Git directory removal");

    assert!(!removal.status.success());
    assert!(String::from_utf8_lossy(&removal.stderr).contains("managed Riftri worktree"));
    assert!(destination.is_dir());
    assert!(
        git(&destination, &["status", "--porcelain=v1"])
            .stdout
            .is_empty()
    );
}

#[cfg(target_os = "macos")]
fn add_dirty_custom_state_view(fixture: &RepositoryFixture, name: &str) -> PathBuf {
    let destination = fixture.directory.path().join(name);
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add", "--detach", "--state-dir"])
        .arg(fixture.directory.path().join("custom-state"))
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("add worktree with custom state");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    fs::write(destination.join("untracked.txt"), "private\n").expect("dirty managed view");
    destination
}

#[cfg(target_os = "macos")]
#[test]
fn work_tree_environment_cannot_hide_the_repository_from_lifecycle_guards() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let destination = add_dirty_custom_state_view(&fixture, "work-tree-environment-view");

    // Git opens the repository it finds from the current directory; the work
    // tree only says where its files are. Neither another repository's
    // missing opt-in nor its empty state registrations may answer for this one.
    let unenabled = RepositoryFixture::new();
    let enabled = RepositoryFixture::new();
    assert!(riftri(&enabled.repository, &["enable"]).status.success());
    for work_tree in [&unenabled.repository, &enabled.repository] {
        let listed = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["worktree", "list", "--all-states"])
            .env("GIT_WORK_TREE", work_tree)
            .current_dir(&fixture.repository)
            .output()
            .expect("list managed worktrees under GIT_WORK_TREE");
        assert!(
            String::from_utf8_lossy(&listed.stdout).contains("work-tree-environment-view"),
            "{}",
            String::from_utf8_lossy(&listed.stdout)
        );
        for arguments in [&["remove", "--force"][..], &["prune"][..]] {
            let guarded = Command::new(env!("CARGO_BIN_EXE_riftri"))
                .args(["exec", "--", "git", "worktree"])
                .args(arguments)
                .args((arguments[0] == "remove").then_some(&destination))
                .env("GIT_WORK_TREE", work_tree)
                .current_dir(&fixture.repository)
                .output()
                .expect("guard lifecycle command under GIT_WORK_TREE");

            assert!(
                !guarded.status.success(),
                "GIT_WORK_TREE let `git worktree {arguments:?}` bypass the journal"
            );
            assert!(
                String::from_utf8_lossy(&guarded.stderr).contains("GIT_WORK_TREE is set"),
                "{}",
                String::from_utf8_lossy(&guarded.stderr)
            );
            assert!(destination.join("untracked.txt").is_file());
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn configured_work_tree_cannot_hide_the_repository_from_the_removal_guard() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let destination = add_dirty_custom_state_view(&fixture, "configured-work-tree-view");
    let other = RepositoryFixture::new();
    let other_root = other.repository.to_str().expect("UTF-8 fixture path");

    let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "-c"])
        .arg(format!("core.worktree={other_root}"))
        .args(["worktree", "remove", "--force"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("guard removal under -c core.worktree");
    assert!(!removal.status.success());
    assert!(String::from_utf8_lossy(&removal.stderr).contains("managed Riftri worktree"));
    assert!(destination.join("untracked.txt").is_file());

    assert!(
        git(
            &fixture.repository,
            &["config", "core.worktree", other_root]
        )
        .status
        .success()
    );
    let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "remove", "--force"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("guard removal under a persisted core.worktree");
    // Lifecycle commands still run Git from the working-tree root, which is
    // now another repository, so the journaled removal refuses instead.
    assert!(!removal.status.success());
    assert!(destination.join("untracked.txt").is_file());
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_move_of_a_managed_view_is_journaled() {
    let fixture = RepositoryFixture::new();
    let source = fixture.directory.path().join("guarded-move-source");
    let destination = fixture.directory.path().join("guarded-move-destination");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/guarded-move",
        ])
        .arg(&source)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    fs::write(source.join("private.txt"), "private move data\n")
        .expect("write private worktree data");

    let moved = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "move"])
        .arg(source.file_name().expect("worktree basename"))
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("move managed worktree");

    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    assert!(!source.exists());
    assert_eq!(
        fs::read_to_string(destination.join("private.txt")).expect("read private worktree data"),
        "private move data\n"
    );
    assert!(fixture.repository.join(".git/riftri/moves").is_dir());

    let status = riftri(&fixture.repository, &["status", "--json"]);
    assert!(status.status.success());
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).expect("parse status");
    assert_eq!(status["operations"]["active_views"], 1);
    assert_eq!(status["operations"]["completed_moves"], 1);
    assert_eq!(
        status["worktrees"][0]["path"],
        fs::canonicalize(&destination)
            .expect("resolve destination")
            .to_str()
            .expect("UTF-8 fixture path")
    );
    assert_eq!(status["diagnostic_issues"], serde_json::json!([]));
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_move_into_a_directory_uses_the_registered_worktree_name() {
    use std::os::unix::fs::symlink;

    // Run the same steps through plain Git and through the enabled shim.
    for managed in [false, true] {
        let fixture = RepositoryFixture::new();
        let repo = &fixture.repository;
        if managed {
            assert!(riftri(repo, &["enable"]).status.success());
        }
        let worktree = |args: &[&str]| {
            if managed {
                riftri(repo, &[&["exec", "--", "git", "worktree"], args].concat())
            } else {
                git(repo, &[&["worktree"], args].concat())
            }
        };
        let added = worktree(&["add", "--detach", "../view"]);
        assert!(
            added.status.success(),
            "{}",
            String::from_utf8_lossy(&added.stderr)
        );
        let source = fixture.directory.path().join("view");
        let parking = fixture.directory.path().join("parking");
        let child = parking.join("view");
        fs::write(source.join("private.txt"), b"private").unwrap();
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("keep"), b"occupied").unwrap();
        symlink(&source, repo.join("alias")).unwrap();
        symlink(&parking, repo.join("parking-link")).unwrap();
        let move_view = || worktree(&["move", "./alias", "parking-link/"]);
        let inventory = || riftri_git::Git::default().list_worktrees(repo).unwrap();
        let move_journals = || {
            fs::read_dir(repo.join(".git/riftri/moves"))
                .map(|entries| entries.count())
                .unwrap_or(0)
        };
        let before = inventory();

        // A nonempty child is refused by both.
        assert!(!move_view().status.success());
        assert_eq!(fs::read(child.join("keep")).unwrap(), b"occupied");
        fs::remove_file(child.join("keep")).unwrap();
        if managed {
            // Git can replace an empty child on POSIX. A journaled move requires
            // the final path to be absent.
            assert!(!move_view().status.success());
            assert!(child.is_dir());
            assert_eq!(move_journals(), 0);
        }
        assert_eq!(inventory(), before);
        assert_eq!(fs::read(source.join("private.txt")).unwrap(), b"private");
        fs::remove_dir(&child).unwrap();
        // Git still reserves a registered child whose directory is gone.
        let stale = git(repo, &["worktree", "add", "--detach", "../parking/view"]);
        assert!(stale.status.success());
        fs::remove_dir_all(&child).unwrap();
        assert!(!move_view().status.success());
        assert!(source.join("private.txt").exists());
        assert_eq!(move_journals(), 0);
        assert!(git(repo, &["worktree", "prune"]).status.success());
        assert_eq!(inventory(), before);
        if managed {
            assert!(!worktree(&["move", "./alias", ""]).status.success());
            // The explicit command keeps requiring a new destination path.
            assert!(
                !riftri(repo, &["worktree", "move", "../view", "../parking"])
                    .status
                    .success()
            );
        }

        let moved = move_view();
        assert!(
            moved.status.success(),
            "{}",
            String::from_utf8_lossy(&moved.stderr)
        );
        assert!(!source.exists());
        assert_eq!(fs::read(child.join("private.txt")).unwrap(), b"private");
        let expected = fs::canonicalize(&child).unwrap();
        assert!(inventory().iter().any(|entry| entry.path == expected));
        if managed {
            let status = riftri(repo, &["status", "--json"]);
            assert!(status.status.success());
            let status: serde_json::Value = serde_json::from_slice(&status.stdout).unwrap();
            assert_eq!(status["worktrees"][0]["path"], expected.to_str().unwrap());
            assert_eq!(status["operations"]["active_views"], 1);
            assert_eq!(status["operations"]["completed_moves"], 1);
            assert_eq!(status["diagnostic_issues"], serde_json::json!([]));
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_worktree_selectors_preserve_ambiguity_and_path_boundaries() {
    let fixture = RepositoryFixture::new();
    assert!(
        git(&fixture.repository, &["config", "core.ignorecase", "true"])
            .status
            .success()
    );
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let left = fixture.directory.path().join("left/shared");
    let right = fixture.directory.path().join("right/shared");
    for path in [&left, &right] {
        fs::create_dir_all(path.parent().expect("worktree parent")).expect("create parent");
        let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["worktree", "add", "--detach"])
            .arg(path)
            .current_dir(&fixture.repository)
            .output()
            .expect("add managed worktree");
        assert!(
            added.status.success(),
            "{}",
            String::from_utf8_lossy(&added.stderr)
        );
    }
    for selector in ["shared", "hared", "./shared", "left//shared"] {
        for operation in ["remove", "move"] {
            let mut args = vec!["exec", "--", "git", "worktree", operation, selector];
            if operation == "move" {
                args.push("moved");
            }
            let output = riftri(&fixture.repository, &args);
            assert!(!output.status.success(), "{operation} accepted {selector}");
            assert!(left.is_dir() && right.is_dir());
        }
    }
    let guarded = riftri(
        &fixture.repository,
        &[
            "exec",
            "--",
            "git",
            "worktree",
            "move",
            "--force",
            "left/shared",
            "moved",
        ],
    );
    assert!(!guarded.status.success());
    assert!(left.is_dir() && right.is_dir());

    // A unique suffix wins even when an unrelated local directory has that name.
    fs::create_dir_all(fixture.repository.join("left/shared")).expect("create local directory");
    let moved = riftri(
        &fixture.repository,
        &[
            "exec",
            "--",
            "git",
            "worktree",
            "move",
            "LEFT/SHARED",
            "moved",
        ],
    );
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    assert!(!left.exists());
    assert!(right.is_dir());
    assert!(fixture.repository.join("left/shared").is_dir());
    assert!(fixture.repository.join("moved/.git").is_file());
    let status = riftri(&fixture.repository, &["status", "--json"]);
    assert!(status.status.success());
    let status: serde_json::Value = serde_json::from_slice(&status.stdout).expect("parse status");
    assert_eq!(status["operations"]["active_views"], 2);
    assert_eq!(status["operations"]["completed_moves"], 1);
    assert_eq!(status["operations"]["completed_removals"], 0);
    assert_eq!(status["diagnostic_issues"], serde_json::json!([]));
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_lifecycle_uses_the_registered_custom_state_directory() {
    let fixture = RepositoryFixture::new();
    let state = fixture.directory.path().join("custom-state");
    let source = fixture.directory.path().join("custom-state-source");
    let destination = fixture.directory.path().join("custom-state-destination");
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add"])
        .arg(&source)
        .args(["-b", "feature/custom-state", "HEAD", "--repository"])
        .arg(&fixture.repository)
        .arg("--state-dir")
        .arg(&state)
        .output()
        .expect("add worktree with custom state");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let moved = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "move"])
        .arg(&source)
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("move custom-state worktree through shim");
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    assert!(String::from_utf8_lossy(&moved.stderr).contains("moved managed Riftri worktree"));
    assert!(state.join("moves").is_dir());

    let removed = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "remove"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("remove custom-state worktree through shim");
    assert!(
        removed.status.success(),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(String::from_utf8_lossy(&removed.stderr).contains("safely removed worktree"));
    assert!(state.join("removals").is_dir());
    assert!(!fixture.repository.join(".git/riftri").exists());
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_prune_checks_and_journals_registered_custom_state() {
    let fixture = RepositoryFixture::new();
    let state = fixture.directory.path().join("custom-prune-state");
    let destination = fixture.directory.path().join("custom-prune-view");
    let stale = fixture.directory.path().join("custom-prune-stale");
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add"])
        .arg(&destination)
        .args(["-b", "feature/custom-prune", "HEAD", "--repository"])
        .arg(&fixture.repository)
        .arg("--state-dir")
        .arg(&state)
        .output()
        .expect("add worktree with custom prune state");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    assert!(
        git(
            &fixture.repository,
            &[
                "worktree",
                "add",
                "-b",
                "feature/custom-prune-stale",
                stale.to_str().expect("UTF-8 fixture path"),
                "HEAD",
            ],
        )
        .status
        .success()
    );
    fs::remove_dir_all(&stale).expect("remove ordinary stale worktree");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let pruned = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "prune"])
        .current_dir(&fixture.repository)
        .output()
        .expect("prune with registered custom state");

    assert!(
        pruned.status.success(),
        "{}",
        String::from_utf8_lossy(&pruned.stderr)
    );
    assert!(String::from_utf8_lossy(&pruned.stderr).contains("pruned stale Git worktree metadata"));
    assert!(destination.is_dir());
    assert!(state.join("prunes").is_dir());
    let inventory = git(&fixture.repository, &["worktree", "list", "--porcelain"]);
    assert!(!String::from_utf8_lossy(&inventory.stdout).contains(stale.to_string_lossy().as_ref()));
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_prune_with_managed_state_is_journaled() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("guarded-prune-view");
    let stale = fixture.directory.path().join("ordinary-stale-view");
    assert!(
        git(
            &fixture.repository,
            &[
                "worktree",
                "add",
                "-b",
                "feature/ordinary-stale",
                stale.to_str().expect("UTF-8 fixture path"),
                "HEAD",
            ],
        )
        .status
        .success()
    );
    fs::remove_dir_all(&stale).expect("remove ordinary worktree outside Git");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/guarded-prune",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );

    let pruned = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "prune"])
        .current_dir(&fixture.repository)
        .output()
        .expect("prune with managed state");

    assert!(
        pruned.status.success(),
        "{}",
        String::from_utf8_lossy(&pruned.stderr)
    );
    assert!(String::from_utf8_lossy(&pruned.stderr).contains("pruned stale Git worktree metadata"));
    assert!(destination.is_dir());
    assert!(fixture.repository.join(".git/riftri/prunes").is_dir());
    let inventory = git(&fixture.repository, &["worktree", "list", "--porcelain"]);
    assert!(!String::from_utf8_lossy(&inventory.stdout).contains(stale.to_string_lossy().as_ref()));

    let status = riftri(&fixture.repository, &["status"]);
    assert!(status.status.success());
    let status = String::from_utf8_lossy(&status.stdout);
    assert!(status.contains("Active views: 1"));
    assert!(status.contains("Completed prunes: 1"));
    assert!(status.contains("Pending prunes: 0"));
}

#[cfg(target_os = "macos")]
#[test]
fn enabled_prune_preserves_a_missing_managed_view_for_repair() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("missing-prune-view");
    let preserved = fixture.directory.path().join("preserved-prune-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/missing-prune",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("create managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    fs::rename(&destination, &preserved).expect("move managed view outside Riftri");

    let pruned = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "prune"])
        .current_dir(&fixture.repository)
        .output()
        .expect("attempt guarded prune");

    assert!(!pruned.status.success());
    // The refusal names the remedy: `riftri repair` retires the stale journal
    // without touching the moved directory (#437).
    let stderr = String::from_utf8_lossy(&pruned.stderr);
    assert!(
        stderr.contains("no longer exists") && stderr.contains("riftri repair"),
        "{stderr}"
    );
    assert!(preserved.is_dir());
    let inventory = git(&fixture.repository, &["worktree", "list", "--porcelain"]);
    assert!(
        String::from_utf8_lossy(&inventory.stdout).contains(destination.to_string_lossy().as_ref())
    );
}

#[test]
fn exec_leaves_non_riftri_worktree_removal_with_real_git() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("ordinary-removed-view");
    assert!(
        git(
            &fixture.repository,
            &[
                "worktree",
                "add",
                "-b",
                "feature/ordinary-removed",
                destination.to_str().expect("UTF-8 fixture path"),
                "HEAD",
            ],
        )
        .status
        .success()
    );
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let removed = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "remove"])
        .arg(&destination)
        .current_dir(&fixture.repository)
        .output()
        .expect("remove ordinary worktree through scoped Git");

    assert!(
        removed.status.success(),
        "ordinary removal failed: {}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(!destination.exists());
    assert!(!fixture.repository.join(".git/riftri/removals").exists());
}

#[test]
fn enabled_unmanaged_force_remove_and_move_still_use_real_git() {
    let fixture = RepositoryFixture::new();
    let removed = fixture.directory.path().join("ordinary-force-remove");
    let moved_from = fixture.directory.path().join("ordinary-move-source");
    let moved_to = fixture.directory.path().join("ordinary-move-destination");
    assert!(
        git(
            &fixture.repository,
            &[
                "worktree",
                "add",
                "-b",
                "feature/ordinary-force-remove",
                removed.to_str().expect("UTF-8 fixture path"),
                "HEAD",
            ],
        )
        .status
        .success()
    );
    assert!(
        git(
            &fixture.repository,
            &[
                "worktree",
                "add",
                "-b",
                "feature/ordinary-move",
                moved_from.to_str().expect("UTF-8 fixture path"),
                "HEAD",
            ],
        )
        .status
        .success()
    );
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let removal = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "remove", "--force"])
        .arg(removed.file_name().expect("worktree basename"))
        .current_dir(&fixture.repository)
        .output()
        .expect("force-remove unmanaged worktree");
    assert!(
        removal.status.success(),
        "{}",
        String::from_utf8_lossy(&removal.stderr)
    );
    assert!(!removed.exists());

    let moved = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "move"])
        .arg(moved_from.file_name().expect("worktree basename"))
        .arg(&moved_to)
        .current_dir(&fixture.repository)
        .output()
        .expect("move unmanaged worktree");
    assert!(
        moved.status.success(),
        "{}",
        String::from_utf8_lossy(&moved.stderr)
    );
    assert!(!moved_from.exists());
    assert!(moved_to.is_dir());
}

#[cfg(target_os = "macos")]
#[test]
fn shell_hook_routes_normal_git_adds_in_enabled_repositories_through_apfs() {
    let fixture = RepositoryFixture::new();
    let cache = tempdir().expect("shell hook cache");
    let destination = fixture.directory.path().join("optimized-shell-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let output = fresh_shell_command("sh")
        .args([
            "-c",
            "eval \"$(\"$RIFTRI_TEST_BIN\" shell hook sh)\"\n\
             git rev-parse --show-toplevel\n\
             git worktree add -b feature/enabled-shell \"$RIFTRI_TEST_DESTINATION\" HEAD",
        ])
        .current_dir(&fixture.repository)
        .env("RIFTRI_TEST_BIN", env!("CARGO_BIN_EXE_riftri"))
        .env("RIFTRI_TEST_DESTINATION", &destination)
        .env("RIFTRI_CACHE_DIR", cache.path())
        .output()
        .expect("run enabled Git through shell hook");

    assert!(
        output.status.success(),
        "enabled shell add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        PathBuf::from(String::from_utf8(output.stdout).unwrap().trim()),
        fs::canonicalize(&fixture.repository).expect("canonical repository path")
    );
    assert!(String::from_utf8_lossy(&output.stderr).contains("optimized APFS worktree"));
    assert!(
        git(&destination, &["status", "--porcelain=v1"])
            .stdout
            .is_empty()
    );
    assert!(fixture.repository.join(".git/riftri/operations").is_dir());
}

/// Editors and IDE Git integrations run `git worktree add -h` to discover the
/// options they may pass, so the one subcommand Riftri intercepts eagerly must
/// still be able to answer for itself.
#[test]
fn enabled_add_help_reaches_real_git() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    for help in ["--help", "-h"] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git", "worktree", "add", help])
            .current_dir(&fixture.repository)
            // Keep any Git installation that would page its help from blocking
            // on a terminal this test does not have.
            .env("GIT_PAGER", "cat")
            .env("PAGER", "cat")
            .output()
            .expect("ask Git for worktree add usage");

        let rendered = format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            rendered.contains("git worktree add"),
            "`worktree add {help}` printed no usage: {rendered}"
        );
        assert!(
            !rendered.contains("is not supported by the optimized add path"),
            "`worktree add {help}` was refused: {rendered}"
        );
    }
}

/// `git worktree add <path> <commit-ish>` only checks out a branch when
/// `<commit-ish>` is an existing local branch. A tag, a raw commit, a
/// remote-tracking ref, or `HEAD` must be refused up front, with the real
/// limitation and the bypass escape hatch, instead of failing part-way through
/// as a branch that does not exist.
#[test]
fn enabled_add_refuses_a_non_branch_revision_before_mutating_anything() {
    let fixture = RepositoryFixture::new();
    assert!(
        git(&fixture.repository, &["tag", "v1.0.0"])
            .status
            .success()
    );
    let head = git(&fixture.repository, &["rev-parse", "HEAD"]);
    assert!(head.status.success());
    let head = String::from_utf8(head.stdout).expect("UTF-8 commit id");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    for revision in ["v1.0.0", head.trim(), "origin/main", "HEAD"] {
        let destination = fixture.directory.path().join("non-branch-view");
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git", "worktree", "add"])
            .arg(&destination)
            .arg(revision)
            .current_dir(&fixture.repository)
            .output()
            .expect("add a worktree at a non-branch revision");

        assert!(!output.status.success(), "{revision} was not refused");
        let message = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(
            message.contains(revision) && message.contains("is not one"),
            "{revision}: {message}"
        );
        assert!(message.contains("--detach"), "{revision}: {message}");
        assert!(message.contains("RIFTRI_BYPASS=1"), "{revision}: {message}");
        assert!(
            !message.contains("existing local branch does not exist"),
            "{revision}: {message}"
        );
        assert!(!destination.exists(), "{revision} left a partial worktree");
    }
}

/// The Git commands one `git <arguments>` starts through the process-scoped
/// shim, recorded by a wrapper that `riftri exec` captures as the real Git,
/// and the command's own output. The log is cleared inside the scope, so it
/// holds only what the shim and Git start for this command.
#[cfg(unix)]
fn git_processes_through_the_shim(directory: &Path, arguments: &[&str]) -> (Vec<String>, Output) {
    let counter = tempdir().expect("counting Git directory");
    let log = counter.path().join("git-invocations");
    let counting = counter.path().join("git");
    fs::write(
        &counting,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$RIFTRI_TEST_GIT_LOG\"\nexec \"$RIFTRI_TEST_REAL_GIT\" \"$@\"\n",
    )
    .expect("write counting Git");
    fs::set_permissions(&counting, fs::Permissions::from_mode(0o755))
        .expect("make counting Git executable");
    let path = std::env::var_os("PATH").expect("PATH is set");
    let path = std::env::join_paths(
        std::iter::once(counter.path().to_path_buf()).chain(std::env::split_paths(&path)),
    )
    .expect("counting PATH");
    let output = fresh_shell_command(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "sh",
            "-c",
            ": > \"$RIFTRI_TEST_GIT_LOG\"; exec git \"$@\"",
            "sh",
        ])
        .args(arguments)
        .current_dir(directory)
        .env("PATH", path)
        .env("RIFTRI_TEST_REAL_GIT", real_git::real_git())
        .env("RIFTRI_TEST_GIT_LOG", &log)
        .output()
        .expect("run Git through the shim");
    let calls = fs::read_to_string(&log)
        .expect("read Git invocation log")
        .lines()
        .map(str::to_owned)
        .collect();
    (calls, output)
}

/// Riftri plans only `git worktree add`, `remove`, `move`, and `prune`. Every
/// other worktree subcommand goes straight to Git: one Git process, the
/// command itself, however the repository and the command are named, and in
/// enabled and disabled repositories alike.
#[cfg(unix)]
#[test]
fn non_lifecycle_worktree_commands_start_one_git_process() {
    let enabled = RepositoryFixture::new();
    assert!(riftri(&enabled.repository, &["enable"]).status.success());
    let disabled = RepositoryFixture::new();
    for fixture in [&enabled, &disabled] {
        let repository = fixture.repository.to_str().expect("UTF-8 fixture path");
        let git_dir = format!("--git-dir={repository}/.git");
        let outside = fixture.directory.path();
        for (directory, arguments) in [
            (fixture.repository.as_path(), &["worktree", "list"][..]),
            (
                fixture.repository.as_path(),
                &["worktree", "list", "--porcelain", "-z"][..],
            ),
            (fixture.repository.as_path(), &["worktree", "repair"][..]),
            (
                fixture.repository.as_path(),
                &["--no-optional-locks", "worktree", "list"][..],
            ),
            (outside, &["-C", repository, "worktree", "list"][..]),
            (outside, &[git_dir.as_str(), "worktree", "list"][..]),
            (
                fixture.repository.as_path(),
                &["-c", "alias.wtl=worktree list", "wtl"][..],
            ),
            (
                fixture.repository.as_path(),
                &["-c", "alias.wt=worktree", "wt", "list"][..],
            ),
        ] {
            let (calls, output) = git_processes_through_the_shim(directory, arguments);
            assert!(
                output.status.success(),
                "git {arguments:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(calls, [arguments.join(" ")], "git {arguments:?}");
        }

        // A stored alias still costs the one read that finds it, and nothing
        // more: the expansion is a passthrough before Git is asked which of
        // its commands run ahead of aliases.
        assert!(
            git(
                &fixture.repository,
                &["config", "alias.wtl", "worktree list"]
            )
            .status
            .success()
        );
        let (calls, output) = git_processes_through_the_shim(&fixture.repository, &["wtl"]);
        assert!(output.status.success());
        assert_eq!(calls.len(), 2, "{calls:?}");
        assert!(calls[0].contains("alias.wtl"), "{calls:?}");
        assert_eq!(calls[1], "wtl");
    }
}

/// `git worktree` without a subcommand, with only `-h`, or with an option or
/// `--` in front of a lifecycle name is a usage error in Git, and stays
/// exactly that through the shim. Git 2.56 made `-h` print usage and exit 0
/// instead of 129; either is accepted as long as the shim matches Git.
#[cfg(unix)]
#[test]
fn worktree_usage_errors_reach_git_unchanged() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    for arguments in [
        &["worktree"][..],
        &["worktree", "-h"][..],
        &["worktree", "--end-of-options", "add", "../view"][..],
        &["worktree", "--", "remove", "../view"][..],
        &["worktree", "ADD", "../view"][..],
        &["worktree", "ad", "../view"][..],
    ] {
        let direct = git(&fixture.repository, arguments);
        let (calls, scoped) = git_processes_through_the_shim(&fixture.repository, arguments);
        let usage_codes: &[i32] = if arguments == ["worktree", "-h"] {
            &[0, 129]
        } else {
            &[129]
        };
        assert!(
            direct
                .status
                .code()
                .is_some_and(|code| usage_codes.contains(&code)),
            "{arguments:?}: {:?}",
            direct.status
        );
        assert!(
            !direct.stdout.is_empty() || !direct.stderr.is_empty(),
            "{arguments:?}"
        );
        assert_eq!(scoped.status.code(), direct.status.code(), "{arguments:?}");
        assert_eq!(scoped.stdout, direct.stdout, "{arguments:?}");
        assert_eq!(scoped.stderr, direct.stderr, "{arguments:?}");
        assert_eq!(calls, [arguments.join(" ")], "{arguments:?}");
    }
    assert!(!fixture.directory.path().join("view").exists());
}

/// The lifecycle subcommands are still planned however they are reached:
/// spelled out, behind `-C` or `--git-dir`, or through an alias. Planning
/// inspects the repository before Git runs, and an alias that leads to one
/// still asks Git which of its commands would run ahead of the alias.
#[cfg(unix)]
#[test]
fn lifecycle_worktree_commands_are_still_planned() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    assert!(
        git(
            &fixture.repository,
            &["config", "alias.wtp", "worktree prune"]
        )
        .status
        .success()
    );
    let repository = fixture.repository.to_str().expect("UTF-8 fixture path");
    let git_dir = format!("--git-dir={repository}/.git");
    let outside = fixture.directory.path();
    for (directory, arguments, alias) in [
        (
            fixture.repository.as_path(),
            &["worktree", "prune", "-n"][..],
            false,
        ),
        (
            outside,
            &["-C", repository, "worktree", "prune", "-n"][..],
            false,
        ),
        (
            outside,
            &[git_dir.as_str(), "worktree", "prune", "-n"][..],
            false,
        ),
        (
            fixture.repository.as_path(),
            &["-c", "alias.wt=worktree", "wt", "prune", "-n"][..],
            true,
        ),
        (
            fixture.repository.as_path(),
            &["-c", "alias.p=worktree prune", "p", "-n"][..],
            true,
        ),
        (fixture.repository.as_path(), &["wtp", "-n"][..], true),
    ] {
        let (calls, output) = git_processes_through_the_shim(directory, arguments);
        assert!(
            output.status.success(),
            "git {arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            calls.iter().any(|call| call.starts_with("rev-parse")),
            "git {arguments:?} was not planned: {calls:?}"
        );
        assert_eq!(
            calls.iter().any(|call| call.starts_with("--list-cmds")),
            alias,
            "git {arguments:?}: {calls:?}"
        );
    }

    // An enabled repository that cannot be inspected still refuses every
    // lifecycle form before Git runs, and still leaves the rest to Git.
    let head = git(&fixture.repository, &["rev-parse", "HEAD"]);
    let head = String::from_utf8(head.stdout).expect("UTF-8 object ID");
    let head = head.trim();
    fs::remove_file(
        fixture
            .repository
            .join(".git/objects")
            .join(&head[..2])
            .join(&head[2..]),
    )
    .expect("remove the HEAD commit object");
    for arguments in [
        &["worktree", "prune", "-n"][..],
        &["-c", "alias.wt=worktree", "wt", "prune", "-n"][..],
        &["wtp", "-n"][..],
    ] {
        let (calls, refused) = git_processes_through_the_shim(&fixture.repository, arguments);
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(!refused.status.success(), "git {arguments:?}");
        assert!(
            stderr.contains("could not be inspected") && stderr.contains("RIFTRI_BYPASS=1"),
            "git {arguments:?}: {stderr}"
        );
        assert!(
            !calls.iter().any(|call| call.ends_with("prune -n")),
            "git {arguments:?} reached Git: {calls:?}"
        );
    }
    let (calls, listed) =
        git_processes_through_the_shim(&fixture.repository, &["worktree", "list"]);
    assert!(listed.status.success());
    assert_eq!(calls, ["worktree list"]);
}

/// Git for Windows can lose an open of `.git/config` to another process
/// replacing it. Git then warns, skips the file and still exits 1 for the
/// missing key, so the opt-in used to read as unset and `git worktree remove
/// --force` went straight to Git. A Git stand-in reproduces that answer for
/// the opt-in on any Unix host.
#[cfg(unix)]
#[test]
fn a_skipped_repository_config_keeps_lifecycle_commands_refused() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let view = fixture.directory.path().join("view");
    let view_argument = view.to_str().expect("UTF-8 view path");
    assert!(
        git(
            &fixture.repository,
            &["worktree", "add", "--quiet", "--detach", view_argument]
        )
        .status
        .success()
    );
    let stand_in = tempdir().expect("Git stand-in directory");
    let log = stand_in.path().join("git-invocations");
    let program = stand_in.path().join("git");
    fs::write(
        &program,
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$RIFTRI_TEST_GIT_LOG\"\n\
         case \" $* \" in *' --local '*riftri.enabled*)\n\
         echo \"warning: unable to access '.git/config': Permission denied\" >&2\n\
         exit 1;;\nesac\nexec \"$RIFTRI_TEST_REAL_GIT\" \"$@\"\n",
    )
    .expect("write Git stand-in");
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755))
        .expect("make Git stand-in executable");
    let path = std::env::var_os("PATH").expect("PATH is set");
    let path = std::env::join_paths(
        std::iter::once(stand_in.path().to_path_buf()).chain(std::env::split_paths(&path)),
    )
    .expect("stand-in PATH");

    let output = fresh_shell_command(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "remove", "--force"])
        .arg(&view)
        .current_dir(&fixture.repository)
        .env("PATH", path)
        .env("RIFTRI_TEST_REAL_GIT", real_git::real_git())
        .env("RIFTRI_TEST_GIT_LOG", &log)
        .output()
        .expect("run Git through the shim");

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(
        stderr.contains("could not be inspected") && stderr.contains("RIFTRI_BYPASS=1"),
        "{stderr}"
    );
    let calls = fs::read_to_string(&log).expect("read Git invocation log");
    assert!(
        !calls
            .lines()
            .any(|call| call.starts_with("worktree remove")),
        "{calls}"
    );
    assert!(view.join("tracked.txt").is_file(), "the view was removed");
}

/// `git worktree prune` must keep working for ordinary callers once managed
/// Riftri state exists: IDEs pass `--no-optional-locks` unconditionally, and
/// `--dry-run` only reports. Options that could remove metadata outside the
/// journal stay refused, now naming what was actually passed.
#[cfg(target_os = "macos")]
#[test]
fn enabled_prune_delegates_neutral_and_read_only_invocations() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("prune-neutral-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/prune-neutral",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );

    for arguments in [
        &["worktree", "prune", "--dry-run"][..],
        &["worktree", "prune", "-n"][..],
        &["worktree", "prune", "-v"][..],
        &["--no-optional-locks", "worktree", "prune"][..],
        &["--no-advice", "worktree", "prune"][..],
        &["worktree", "prune"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git"])
            .args(arguments)
            .current_dir(&fixture.repository)
            .output()
            .expect("prune through the intercepted shim");

        assert!(
            output.status.success(),
            "git {arguments:?} was refused: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        // Every form above leaves the live managed view in place.
        assert!(
            destination.is_dir(),
            "git {arguments:?} removed a live view"
        );
    }

    let expired = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "prune", "--expire"])
        .arg("1.day.ago")
        .current_dir(&fixture.repository)
        .output()
        .expect("prune with an expiry window");
    assert!(!expired.status.success());
    let message = String::from_utf8_lossy(&expired.stderr);
    assert!(
        message.contains("`git worktree prune --expire 1.day.ago`"),
        "refusal did not describe the actual input: {message}"
    );
    assert!(message.contains("RIFTRI_BYPASS=1"), "{message}");
}

/// `git worktree prune -v` is a verbose *prune*: with a hand-deleted managed
/// worktree it must hit the same journaled-path refusal as a bare prune, and
/// real Git must never remove the managed lifecycle metadata behind the
/// journal. A dry run stays delegated and removes nothing even with an
/// expiry window, while a dry run with an unknown option stays fail-closed.
#[cfg(target_os = "macos")]
#[test]
fn enabled_prune_verbose_never_bypasses_the_journal() {
    let fixture = RepositoryFixture::new();
    let destination = fixture.directory.path().join("prune-verbose-view");
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            "-b",
            "feature/prune-verbose",
        ])
        .arg(&destination)
        .arg("HEAD")
        .current_dir(&fixture.repository)
        .output()
        .expect("add managed worktree");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );

    // Hand-delete the managed view so real Git would consider it prunable.
    fs::remove_dir_all(&destination).expect("delete managed view by hand");
    let metadata = fixture.repository.join(".git/worktrees/prune-verbose-view");
    assert!(metadata.is_dir(), "expected linked-worktree metadata");

    for arguments in [
        &["worktree", "prune", "-v"][..],
        &["worktree", "prune", "--verbose"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git"])
            .args(arguments)
            .current_dir(&fixture.repository)
            .output()
            .expect("verbose prune through the intercepted shim");

        // The journaled path refuses while the managed view is missing, and
        // real Git must not have pruned the metadata behind the journal.
        assert!(
            !output.status.success(),
            "git {arguments:?} succeeded against a missing managed view"
        );
        assert!(
            metadata.is_dir(),
            "git {arguments:?} removed managed lifecycle metadata"
        );
    }

    // A dry run only reports: delegated, successful, metadata intact.
    for arguments in [
        &["worktree", "prune", "--dry-run"][..],
        &["worktree", "prune", "--dry-run", "-v"][..],
        &["worktree", "prune", "--dry-run", "--expire", "1.day.ago"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git"])
            .args(arguments)
            .current_dir(&fixture.repository)
            .output()
            .expect("dry-run prune through the intercepted shim");
        assert!(
            output.status.success(),
            "git {arguments:?} was refused: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            metadata.is_dir(),
            "git {arguments:?} removed metadata despite --dry-run"
        );
    }

    // Unknown options stay fail-closed even beside a dry run.
    let refused = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args([
            "exec",
            "--",
            "git",
            "worktree",
            "prune",
            "--dry-run",
            "--unknown-option",
        ])
        .current_dir(&fixture.repository)
        .output()
        .expect("unknown prune option through the intercepted shim");
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("RIFTRI_BYPASS=1"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
}

/// Give the fixture an `origin` remote whose `feature` branch exists only as
/// the remote-tracking ref `origin/feature`.
#[cfg(target_os = "macos")]
fn add_origin_with_feature_branch(fixture: &RepositoryFixture) {
    let upstream = fixture.directory.path().join("upstream.git");
    assert!(
        Command::new("git")
            .args(["clone", "--quiet", "--bare"])
            .arg(&fixture.repository)
            .arg(&upstream)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        git(&upstream, &["branch", "feature", "HEAD"])
            .status
            .success()
    );
    assert!(
        Command::new("git")
            .args(["remote", "add", "origin"])
            .arg(&upstream)
            .current_dir(&fixture.repository)
            .status()
            .unwrap()
            .success()
    );
    assert!(
        git(&fixture.repository, &["fetch", "--quiet", "origin"])
            .status
            .success()
    );
}

/// The upstream Git configured for `branch`, or `None`.
#[cfg(target_os = "macos")]
fn upstream_of(repository: &Path, branch: &str) -> Option<String> {
    let output = git(
        repository,
        &[
            "rev-parse",
            "--abbrev-ref",
            &format!("{branch}@{{upstream}}"),
        ],
    );
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// `git worktree add -b task <path> origin/feature` makes `task` track
/// `origin/feature`: that is Git's `branch.autoSetupMerge` default for a
/// remote-tracking start point. Riftri used to hand its internal Git call the
/// resolved commit instead of the name, so the add succeeded with no upstream
/// and a later `git push` or `git pull` behaved differently, silently. A local
/// start point must still get no upstream, exactly as with Git.
#[cfg(target_os = "macos")]
#[test]
fn intercepted_add_sets_up_tracking_exactly_as_git_does() {
    let fixture = RepositoryFixture::new();
    add_origin_with_feature_branch(&fixture);
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    for (branch, start, expected) in [
        ("task", "origin/feature", Some("origin/feature")),
        ("local-start", "HEAD", None),
    ] {
        let destination = fixture.directory.path().join(branch);
        let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["exec", "--", "git", "worktree", "add", "-b", branch])
            .arg(&destination)
            .arg(start)
            .current_dir(&fixture.repository)
            .output()
            .expect("intercepted add");
        assert!(
            added.status.success(),
            "{branch}: {}",
            String::from_utf8_lossy(&added.stderr)
        );
        assert!(
            destination.join(".git").exists(),
            "{branch} must be a Riftri worktree"
        );
        assert_eq!(
            upstream_of(&fixture.repository, branch).as_deref(),
            expected,
            "{branch} from {start}"
        );
    }
}

/// `git -c branch.autoSetupMerge=<value> worktree add` has to leave the same
/// upstream as plain Git. `simple` needs Git 2.37.
#[cfg(target_os = "macos")]
#[test]
fn intercepted_add_honors_the_invocations_tracking_setting_as_git_does() {
    let fixture = RepositoryFixture::new();
    add_origin_with_feature_branch(&fixture);
    assert!(
        git(&fixture.repository, &["branch", "local-base"])
            .status
            .success()
    );
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    for (setting, start, expected) in [
        ("simple", "origin/feature", None),
        ("false", "origin/feature", None),
        ("true", "origin/feature", Some("origin/feature")),
        ("always", "local-base", Some("local-base")),
    ] {
        let option = format!("branch.autoSetupMerge={setting}");
        let add = |program: &mut Command, branch: &str| {
            let destination = fixture.directory.path().join(branch);
            let added = program
                .args(["-c", &option, "worktree", "add", "-b", branch, "--"])
                .arg(&destination)
                .arg(start)
                .current_dir(&fixture.repository)
                .output()
                .expect("run the add");
            assert!(
                added.status.success(),
                "{branch}: {}",
                String::from_utf8_lossy(&added.stderr)
            );
            (
                upstream_of(&fixture.repository, branch),
                String::from_utf8_lossy(&added.stderr).into_owned(),
            )
        };

        let (plain, _) = add(&mut Command::new("git"), &format!("plain-{setting}"));
        let (intercepted, stderr) = add(
            Command::new(env!("CARGO_BIN_EXE_riftri")).args(["exec", "--", "git"]),
            &format!("riftri-{setting}"),
        );
        assert!(
            stderr.contains("Riftri created an optimized"),
            "{setting} was not optimized: {stderr}"
        );
        assert_eq!(plain.as_deref(), expected, "plain Git with {setting}");
        assert_eq!(intercepted, plain, "{setting}");
    }
}

/// The explicit command mirrors Git's syntax, so it follows the same rule.
#[cfg(target_os = "macos")]
#[test]
fn explicit_add_sets_up_tracking_exactly_as_git_does() {
    let fixture = RepositoryFixture::new();
    add_origin_with_feature_branch(&fixture);
    let destination = fixture.directory.path().join("explicit-task");
    let state = fixture.directory.path().join("state");
    let added = riftri(
        &fixture.repository,
        &[
            "worktree",
            "add",
            destination.to_str().unwrap(),
            "-b",
            "explicit-task",
            "origin/feature",
            "--state-dir",
            state.to_str().unwrap(),
        ],
    );
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    assert_eq!(
        upstream_of(&fixture.repository, "explicit-task").as_deref(),
        Some("origin/feature")
    );
}

/// The `mktemp -d` pattern under interception: Git accepts an existing empty
/// directory as the destination, so enabling Riftri must not refuse it (#437).
#[cfg(target_os = "macos")]
#[test]
fn intercepted_worktree_add_accepts_an_existing_empty_directory_like_git() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let destination = fixture.directory.path().join("tmp.precreated");
    fs::create_dir(&destination).expect("create empty destination");
    let added = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["exec", "--", "git", "worktree", "add"])
        .arg(&destination)
        .args(["-b", "from-mktemp"])
        .current_dir(&fixture.repository)
        .output()
        .expect("intercepted add");
    assert!(
        added.status.success(),
        "{}",
        String::from_utf8_lossy(&added.stderr)
    );
    assert!(destination.join("tracked.txt").is_file());
    assert!(
        git(&destination, &["status", "--porcelain=v1"])
            .stdout
            .is_empty()
    );
}

fn doctor_blocker_kinds(repository: &Path, destination: &Path) -> Vec<String> {
    let doctor = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["doctor", "--json", "--destination"])
        .arg(destination)
        .current_dir(repository)
        .output()
        .expect("run destination-aware doctor");
    assert!(doctor.status.success());
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).expect("doctor JSON");
    report["destination_readiness"]["blockers"]
        .as_array()
        .expect("blockers")
        .iter()
        .map(|blocker| blocker["kind"].as_str().expect("kind").to_owned())
        .collect()
}

/// `doctor --destination` promised "ready" for destinations the add then
/// refused: a non-empty directory, a symbolic link, and a parent the user
/// cannot write. Its verdict must match what the add will do.
#[cfg(unix)]
#[test]
fn doctor_blocks_destinations_the_add_would_refuse() {
    use std::os::unix::fs::PermissionsExt;

    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let root = fixture.directory.path();
    let full = root.join("full");
    fs::create_dir(&full).expect("create non-empty directory");
    fs::write(full.join("file"), "x").expect("populate directory");
    let target = root.join("target");
    fs::create_dir(&target).expect("create link target");
    let link = root.join("link");
    std::os::unix::fs::symlink(&target, &link).expect("create symlink");
    let empty = root.join("empty");
    fs::create_dir(&empty).expect("create empty directory");

    for refused in [&full, &link] {
        let kinds = doctor_blocker_kinds(&fixture.repository, refused);
        assert!(
            kinds.iter().any(|kind| kind == "destination"),
            "{refused:?}: {kinds:?}"
        );
        let added = riftri(
            &fixture.repository,
            &["worktree", "add", refused.to_str().unwrap(), "--detach"],
        );
        assert!(!added.status.success(), "the add refuses {refused:?} too");
    }
    // An existing empty directory is accepted by both.
    let kinds = doctor_blocker_kinds(&fixture.repository, &empty);
    assert!(!kinds.iter().any(|kind| kind == "destination"), "{kinds:?}");

    let read_only = root.join("read-only");
    fs::create_dir(&read_only).expect("create read-only parent");
    fs::set_permissions(&read_only, fs::Permissions::from_mode(0o555)).expect("make read-only");
    let writable = fs::metadata(&read_only).unwrap().permissions().mode() & 0o200 != 0;
    // SAFETY: geteuid has no preconditions.
    if !writable && unsafe { libc::geteuid() } != 0 {
        let kinds = doctor_blocker_kinds(&fixture.repository, &read_only.join("wt"));
        assert!(
            kinds.iter().any(|kind| kind == "destination-parent"),
            "{kinds:?}"
        );
    }
    fs::set_permissions(&read_only, fs::Permissions::from_mode(0o755)).expect("restore");
}

/// An add from a cone-mode sparse worktree inherits its cone, as Git does, so
/// the source's sparse settings block nothing. `doctor` checked them as if
/// the add ignored the cone and reported the repository blocked.
#[test]
fn doctor_accepts_an_add_from_a_cone_mode_sparse_worktree() {
    let fixture = RepositoryFixture::new();
    assert!(
        git(&fixture.repository, &["config", "core.quotePath", "true"])
            .status
            .success()
    );
    fs::create_dir(fixture.repository.join("café")).expect("create directory");
    fs::write(fixture.repository.join("café/file.txt"), "sub\n").expect("write file");
    assert!(git(&fixture.repository, &["add", "café"]).status.success());
    assert!(
        git(&fixture.repository, &["commit", "--quiet", "-m", "sub"])
            .status
            .success()
    );
    assert!(
        git(
            &fixture.repository,
            &["sparse-checkout", "set", "--cone", "café"]
        )
        .status
        .success()
    );
    assert!(riftri(&fixture.repository, &["enable"]).status.success());

    let doctor = riftri(&fixture.repository, &["doctor", "--json"]);
    assert!(doctor.status.success());
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).expect("doctor JSON");
    let compatibility = &report["repository_compatibility"];
    assert_eq!(
        compatibility["value"]["compatible"], true,
        "{compatibility}"
    );

    let kinds = doctor_blocker_kinds(
        &fixture.repository,
        &fixture.directory.path().join("from-sparse"),
    );
    assert!(
        !kinds.iter().any(|kind| kind == "sparse-checkout"),
        "{kinds:?}"
    );
}

/// Without `--destination`, `doctor` probes only the repository's own volume;
/// the repository directory is never judged as a place to add a worktree.
#[test]
fn doctor_without_a_destination_does_not_judge_the_repository_as_one() {
    let fixture = RepositoryFixture::new();
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let doctor = riftri(&fixture.repository, &["doctor", "--json"]);
    assert!(doctor.status.success());
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).expect("doctor JSON");
    let kinds = report["destination_readiness"]["blockers"]
        .as_array()
        .expect("blockers")
        .iter()
        .map(|blocker| blocker["kind"].as_str().expect("kind").to_owned())
        .collect::<Vec<_>>();
    assert!(!kinds.iter().any(|kind| kind == "destination"), "{kinds:?}");
}

/// A directory whose `git` reports `version` for `git --version` and hands
/// every other command to the real Git.
#[cfg(unix)]
fn git_reporting_version(directory: &Path, version: &str) -> PathBuf {
    let bin = directory.join(format!("git-{version}"));
    fs::create_dir_all(&bin).expect("create fake Git directory");
    let git = bin.join("git");
    fs::write(
        &git,
        format!(
            "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'git version {version}'; exit 0; fi\nexec \"$RIFTRI_TEST_REAL_GIT\" \"$@\"\n"
        ),
    )
    .expect("write fake Git");
    fs::set_permissions(&git, fs::Permissions::from_mode(0o755)).expect("make fake Git executable");
    bin
}

/// A fresh, unactivated Riftri whose `PATH` finds `bin` first.
#[cfg(unix)]
fn riftri_with_git_first(bin: &Path, directory: &Path, arguments: &[&str]) -> Output {
    let real_git = real_git::real_git();
    let path = std::env::var_os("PATH").expect("PATH is set");
    let path = std::env::join_paths(
        std::iter::once(bin.to_path_buf()).chain(std::env::split_paths(&path)),
    )
    .expect("fixture PATH");
    let mut command = fresh_shell_command(env!("CARGO_BIN_EXE_riftri"));
    command
        .args(arguments)
        .current_dir(directory)
        .env("PATH", path)
        .env("RIFTRI_TEST_REAL_GIT", real_git)
        .env("RIFTRI_CACHE_DIR", bin.with_file_name("cache"))
        .output()
        .expect("run Riftri CLI")
}

/// Activation records the Git every later shim call delegates to, and the shim
/// trusts that Git to run its own builtins before any alias. A Git older than
/// the supported minimum is refused there, before anything starts or changes:
/// on Git 2.22 `switch` is not a builtin, so `alias.switch` could run a
/// lifecycle command the shim never planned.
#[cfg(unix)]
#[test]
fn activation_refuses_a_git_older_than_the_supported_minimum() {
    let fixture = RepositoryFixture::new();
    let old = git_reporting_version(fixture.directory.path(), "2.35.8");
    let marker = fixture.directory.path().join("ran");
    let touch = format!("touch '{}'", marker.display());
    let cache = fixture.directory.path().join("cache");

    for arguments in [
        &["exec", "--", "sh", "-c", touch.as_str()][..],
        &["shell", "hook", "sh"][..],
        &["enable"][..],
    ] {
        let output = riftri_with_git_first(&old, &fixture.repository, arguments);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(3), "{arguments:?}: {stderr}");
        assert!(
            stderr.contains("requires Git 2.36 or later") && stderr.contains("git version 2.35.8"),
            "{arguments:?}: {stderr}"
        );
        assert!(output.stdout.is_empty(), "{arguments:?}");
    }
    assert!(!marker.exists(), "the scoped command must not start");
    let enabled = git(
        &fixture.repository,
        &["config", "--local", "--get", "riftri.enabled"],
    );
    assert!(enabled.stdout.is_empty(), "enable must not write consent");
    assert!(!cache.exists());

    let json = riftri_with_git_first(
        &old,
        &fixture.repository,
        &["--json-errors", "exec", "--", "sh", "-c", touch.as_str()],
    );
    let receipt: serde_json::Value =
        serde_json::from_slice(&json.stderr).expect("JSON failure receipt");
    assert_eq!(receipt["code"], "unsupported-git-version", "{receipt}");
    assert_eq!(receipt["category"], "policy", "{receipt}");

    let doctor = riftri_with_git_first(&old, &fixture.repository, &["doctor", "--json"]);
    let report: serde_json::Value = serde_json::from_slice(&doctor.stdout).expect("doctor JSON");
    assert_eq!(report["git"]["available"], false, "{report}");
    assert_eq!(report["git"]["value"]["version"], "git version 2.35.8");
    assert!(
        report["destination_readiness"]["blockers"]
            .as_array()
            .expect("blockers")
            .iter()
            .any(|blocker| blocker["kind"] == "git"
                && blocker["explanation"]
                    .as_str()
                    .is_some_and(|explanation| explanation.contains("2.36"))),
        "{report}"
    );

    // Disabling stays available on any Git, so consent can always be withdrawn.
    assert!(riftri(&fixture.repository, &["enable"]).status.success());
    let disable = riftri_with_git_first(&old, &fixture.repository, &["disable"]);
    assert!(
        disable.status.success(),
        "{}",
        String::from_utf8_lossy(&disable.stderr)
    );
}

/// The minimum itself, and the vendor and platform suffixes real Git builds
/// print, are accepted.
#[cfg(unix)]
#[test]
fn activation_accepts_the_supported_minimum_and_vendor_versions() {
    let fixture = RepositoryFixture::new();
    for version in ["2.36.0", "2.50.1 (Apple Git-155)", "2.47.1.windows.1"] {
        let bin = git_reporting_version(fixture.directory.path(), version);
        let output = riftri_with_git_first(&bin, &fixture.repository, &["exec", "--", "true"]);
        assert!(
            output.status.success(),
            "{version}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
