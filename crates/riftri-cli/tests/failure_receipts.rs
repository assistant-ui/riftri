use std::process::Command;

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[path = "support/real_git.rs"]
mod real_git;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod support;

#[test]
fn json_errors_emit_one_parseable_lifecycle_receipt_on_stderr() {
    let outside_repository = tempfile::tempdir().expect("temporary non-repository");
    let destination = outside_repository.path().join("view");
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .arg("--json-errors")
        .args(["worktree", "add"])
        .arg(&destination)
        .args(["-b", "feature/receipt", "--repository"])
        .arg(outside_repository.path())
        .output()
        .expect("run Riftri with JSON failures enabled");

    // Policy refusal: exit 3, mirroring the receipt's category.
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty());
    let receipt: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("stderr is one JSON receipt");
    assert_eq!(receipt["schemaVersion"], 1);
    assert_eq!(receipt["outcome"], "failed");
    assert_eq!(receipt["operation"], "worktree-add");
    // Standing outside a repository is the caller's mistake, not an
    // operational failure: nothing was attempted, retrying cannot help, and
    // there is no command Riftri could suggest that would change the answer.
    assert_eq!(receipt["code"], "not-a-repository");
    assert_eq!(receipt["category"], "policy");
    assert_eq!(receipt["cleanup"], "not-needed");
    assert_eq!(receipt["recovery"], "not-required");
    assert_eq!(receipt["nextCommand"], serde_json::Value::Null);
    assert_eq!(
        receipt["repository"],
        outside_repository.path().display().to_string()
    );
}

/// A usage error is a failure, so `--json-errors` must report it as one JSON
/// receipt on stderr rather than clap's human-readable text. The receipt keeps
/// clap's usage exit code (2) so automation still tells a usage error apart
/// from an operational command failure (1).
#[test]
fn json_errors_report_usage_errors_as_one_receipt_with_exit_two() {
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .arg("--json-errors")
        .args(["worktree", "add"])
        .output()
        .expect("run Riftri with a missing required argument");

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let receipt: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("stderr is one JSON receipt");
    assert_eq!(receipt["schemaVersion"], 1);
    assert_eq!(receipt["outcome"], "failed");
    assert_eq!(receipt["code"], "usage-error");
    assert_eq!(receipt["category"], "usage");
    assert_eq!(receipt["cleanup"], "not-needed");
    assert_eq!(receipt["recovery"], "not-required");
    assert!(receipt["operation"].is_null());
    assert!(receipt["phase"].is_null());
    assert!(receipt["nextCommand"].is_null());
    assert!(
        receipt["message"]
            .as_str()
            .expect("message")
            .contains("required arguments were not provided"),
        "the receipt carries clap's diagnostic: {}",
        receipt["message"]
    );
}

/// Without `--json-errors`, the very same usage error keeps clap's exact
/// human-readable behavior: plain text on stderr, exit 2, and not JSON.
#[test]
fn usage_errors_without_json_errors_stay_plain_clap_text() {
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add"])
        .output()
        .expect("run Riftri with a missing required argument");

    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("required arguments were not provided"),
        "clap's text is preserved: {stderr}"
    );
    assert!(
        serde_json::from_slice::<serde_json::Value>(&output.stderr).is_err(),
        "unflagged usage errors must not become JSON: {stderr}"
    );
}

/// `--help` and `--version` route through clap's error path with a success exit
/// too, but they are not failures: `--json-errors` must leave them untouched.
#[test]
fn json_errors_leave_help_and_version_untouched() {
    for flag in ["--help", "--version"] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .arg("--json-errors")
            .arg(flag)
            .output()
            .unwrap_or_else(|error| panic!("run Riftri {flag}: {error}"));

        assert_eq!(output.status.code(), Some(0), "{flag} exits successfully");
        assert!(
            output.stderr.is_empty(),
            "{flag} prints to stdout, not stderr"
        );
        assert!(
            serde_json::from_slice::<serde_json::Value>(&output.stdout).is_err(),
            "{flag} must not become a JSON receipt"
        );
    }
}

#[test]
fn policy_refusals_still_report_no_recovery() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    let state = fixture.path().join("state");
    let plain = repository.join("plain");
    std::fs::create_dir(&repository).expect("create repository");
    std::fs::create_dir(&state).expect("create state directory");
    git(&repository, &["init", "--quiet"]);
    std::fs::create_dir(&plain).expect("create unmanaged directory");

    let (receipt, exit_code) = riftri_json_error(
        &repository,
        &[
            "worktree",
            "remove",
            plain.to_str().expect("utf-8 path"),
            "--state-dir",
            state.to_str().expect("utf-8 path"),
        ],
    );

    assert_eq!(exit_code, Some(3));
    assert_eq!(receipt["operation"], "worktree-remove");
    assert_eq!(receipt["code"], "invalid-request");
    assert_eq!(receipt["category"], "policy");
    assert_eq!(receipt["cleanup"], "not-needed");
    assert_eq!(receipt["recovery"], "not-required");
    assert!(receipt["nextCommand"].is_null());
    assert!(
        receipt["message"]
            .as_str()
            .expect("message")
            .contains("is not an active Riftri-managed worktree")
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn pending_move_receipts_require_repair_with_the_state_directory() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    if !native_cow_supported(fixture.path()) {
        return;
    }
    let repository = fixture.path().join("repository");
    let state = fixture.path().join("state");
    let source = fixture.path().join("mover");
    let destination = fixture.path().join("moved");
    init_repository_with_commit(&repository);
    add_managed_worktree(&repository, &source, &state);

    // A move whose outcome Riftri cannot verify leaves a durable pending move
    // journal, exactly as an interrupted process would. A plain Git refusal is
    // not enough: once the paths prove nothing moved, that move is cancelled.
    let failing_git = git_failing_then_inventory(fixture.path(), "move");
    let (_, exit_code) = riftri_json_error_with_git(
        &repository,
        &[
            "worktree",
            "move",
            source.to_str().unwrap(),
            destination.to_str().unwrap(),
            "--state-dir",
            state.to_str().unwrap(),
        ],
        &failing_git,
    );
    assert_ne!(exit_code, Some(0));

    // Every lifecycle command blocked by the pending move must report the
    // recovery obligation, not a generic policy refusal (guards from #178).
    let move_again = [
        "worktree",
        "move",
        source.to_str().unwrap(),
        destination.to_str().unwrap(),
        "--state-dir",
        state.to_str().unwrap(),
    ];
    let compact = [
        "worktree",
        "compact",
        source.to_str().unwrap(),
        "--state-dir",
        state.to_str().unwrap(),
    ];
    let remove = [
        "worktree",
        "remove",
        source.to_str().unwrap(),
        "--state-dir",
        state.to_str().unwrap(),
    ];
    let prune = ["worktree", "prune", "--state-dir", state.to_str().unwrap()];
    for (operation, arguments) in [
        ("worktree-move", move_again.as_slice()),
        ("worktree-compact", compact.as_slice()),
        ("worktree-remove", remove.as_slice()),
        ("worktree-prune", prune.as_slice()),
    ] {
        let (receipt, exit_code) = riftri_json_error(&repository, arguments);
        assert_eq!(exit_code, Some(1), "{operation} exits as operational");
        assert_eq!(receipt["operation"], operation);
        assert_pending_recovery_receipt(&receipt, &state);
    }
    assert!(source.join("tracked.txt").is_file(), "source is preserved");

    // The advertised nextCommand actually clears the pending state.
    let repair = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["repair", "--state-dir"])
        .arg(&state)
        .current_dir(&repository)
        .output()
        .expect("run riftri repair");
    assert!(
        repair.status.success(),
        "repair failed: {}",
        String::from_utf8_lossy(&repair.stderr)
    );
    assert!(destination.join("tracked.txt").is_file(), "move completed");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn pending_removal_receipts_require_repair_with_the_state_directory() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    if !native_cow_supported(fixture.path()) {
        return;
    }
    let repository = fixture.path().join("repository");
    let state = fixture.path().join("state");
    let worktree = fixture.path().join("goner");
    init_repository_with_commit(&repository);
    add_managed_worktree(&repository, &worktree, &state);

    // A removal whose outcome Riftri cannot verify strands its journal,
    // exactly as an interrupted process would. A plain Git refusal is not
    // enough: once the view is proven back in place, the removal is cancelled.
    let remove = [
        "worktree",
        "remove",
        worktree.to_str().unwrap(),
        "--state-dir",
        state.to_str().unwrap(),
    ];
    let failing_git = git_failing_then_inventory(fixture.path(), "remove");
    let (_, exit_code) = riftri_json_error_with_git(&repository, &remove, &failing_git);
    assert_ne!(exit_code, Some(0));

    let (receipt, exit_code) = riftri_json_error(&repository, &remove);
    assert_eq!(exit_code, Some(1));
    assert_eq!(receipt["operation"], "worktree-remove");
    assert_pending_recovery_receipt(&receipt, &state);
    assert!(
        receipt["message"]
            .as_str()
            .expect("message")
            .contains("a removal of")
    );

    let repair = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["repair", "--state-dir"])
        .arg(&state)
        .current_dir(&repository)
        .output()
        .expect("run riftri repair");
    assert!(
        repair.status.success(),
        "repair failed: {}",
        String::from_utf8_lossy(&repair.stderr)
    );
    assert!(!worktree.exists(), "repair completed the pending removal");
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn pending_prune_journal_blocks_prune_with_a_recovery_receipt() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    let state = fixture.path().join("state");
    init_repository_with_commit(&repository);
    write_pending_prune_journal(&repository, &state);

    let (receipt, exit_code) = riftri_json_error(
        &repository,
        &["worktree", "prune", "--state-dir", state.to_str().unwrap()],
    );
    assert_eq!(exit_code, Some(1));
    assert_eq!(receipt["operation"], "worktree-prune");
    assert_pending_recovery_receipt(&receipt, &state);
}

/// The regression that matters: take the `nextCommand` a receipt advertises,
/// run it through a real shell from an unrelated working directory, and prove
/// it reaches the pending journal.
///
/// A repository and a state directory under paths containing a space and a
/// quote are exactly what an unquoted, `Path::display`-rendered suggestion
/// breaks: the shell splits the path, repair inspects a directory that does
/// not exist, and a missing directory used to report a confident all-clear.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn the_suggested_command_recovers_state_under_paths_with_spaces_and_quotes() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let awkward = fixture.path().join("My Projects and 'quotes'");
    let repository = awkward.join("app");
    let state = awkward.join("state dir");
    std::fs::create_dir(&awkward).expect("create awkward parent directory");
    init_repository_with_commit(&repository);
    write_pending_prune_journal(&repository, &state);

    let (receipt, exit_code) = riftri_json_error(
        &repository,
        &["worktree", "prune", "--state-dir", state.to_str().unwrap()],
    );
    assert_eq!(exit_code, Some(1));
    assert_pending_recovery_receipt(&receipt, &state);

    // Run the advertised command verbatim, only substituting the binary under
    // test for `riftri`, and from the fixture root rather than the repository
    // so nothing but the command itself can select the right state.
    let next_command = receipt["nextCommand"].as_str().expect("next command");
    let program = next_command
        .strip_prefix("riftri ")
        .expect("nextCommand invokes riftri");
    let quoted_binary =
        riftri_core::shell_quoted_path(std::path::Path::new(env!("CARGO_BIN_EXE_riftri")))
            .expect("the test binary path is representable");
    let repair = Command::new("sh")
        .arg("-c")
        .arg(format!("{quoted_binary} {program}"))
        .current_dir(fixture.path())
        .output()
        .expect("run the advertised recovery command");

    let stdout = String::from_utf8_lossy(&repair.stdout);
    assert!(
        repair.status.success(),
        "advertised command failed: {}\n{stdout}",
        String::from_utf8_lossy(&repair.stderr)
    );
    assert!(
        stdout.contains(&format!(
            "State: {}",
            receipt["stateDirectory"].as_str().expect("state directory")
        )),
        "repair inspected a different state directory: {stdout}"
    );
    assert!(
        stdout.contains("Scanned operations: 1"),
        "repair found no journal, which is the false all-clear: {stdout}"
    );
    assert!(
        stdout.contains("Recovered prunes: 1"),
        "repair did not resume the pending prune: {stdout}"
    );
    let journal: serde_json::Value = serde_json::from_slice(
        &std::fs::read(state.join("prunes/prune-1.json")).expect("read prune journal"),
    )
    .expect("parse prune journal");
    assert_eq!(journal["phase"], "complete");
}

/// A `--state-dir` the caller named explicitly must exist. Answering "nothing
/// needs attention" for a directory Riftri never found is how a mistyped or
/// shell-split path hides a real pending journal.
#[test]
fn an_explicitly_named_missing_state_directory_never_reports_an_all_clear() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let missing = fixture.path().join("absent state");

    for subcommand in [
        vec!["repair"],
        vec!["status"],
        vec!["gc"],
        vec!["worktree", "list"],
    ] {
        let mut arguments = subcommand.clone();
        arguments.push("--state-dir");
        arguments.push(missing.to_str().expect("utf-8 path"));
        let (receipt, exit_code) = riftri_json_error(fixture.path(), &arguments);

        assert_eq!(exit_code, Some(3), "{subcommand:?} must refuse");
        assert_eq!(receipt["code"], "invalid-request");
        let message = receipt["message"].as_str().expect("message");
        assert!(message.contains("does not exist"), "{message}");
        assert!(message.contains("not an all-clear"), "{message}");
        assert_eq!(
            receipt["stateDirectory"],
            missing.display().to_string(),
            "the refused directory stays machine-readable"
        );
    }
}

/// A missing registered state directory blocks cross-state safety checks, but
/// retrying or inspecting the explicitly selected healthy state cannot fix
/// it. The receipt must identify the stale registration and advertise the
/// existing non-destructive unregister command that clears the blocker.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_stale_state_registration_has_an_actionable_policy_receipt() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    if !native_cow_supported(fixture.path()) {
        return;
    }
    let repository = fixture.path().join("repository");
    let selected_state = fixture.path().join("current state");
    let missing_state = fixture.path().join("removed 'state'");
    let destination = fixture.path().join("view");
    init_repository_with_commit(&repository);
    std::fs::create_dir(&selected_state).expect("create selected state directory");
    git(
        &repository,
        &[
            "config",
            "--local",
            "--add",
            "riftri.stateDirectory",
            missing_state.to_str().expect("UTF-8 missing state path"),
        ],
    );

    let (receipt, exit_code) = riftri_json_error(
        fixture.path(),
        &[
            "worktree",
            "add",
            destination.to_str().expect("UTF-8 destination"),
            "-b",
            "stale-state-receipt",
            "--repository",
            repository.to_str().expect("UTF-8 repository"),
            "--state-dir",
            selected_state.to_str().expect("UTF-8 selected state"),
        ],
    );

    assert_eq!(exit_code, Some(3));
    assert_eq!(receipt["operation"], "worktree-add");
    assert_eq!(receipt["code"], "stale-state-registration");
    assert_eq!(receipt["category"], "policy");
    assert_eq!(receipt["cleanup"], "not-needed");
    assert_eq!(receipt["recovery"], "required");
    assert_eq!(
        receipt["stateDirectory"],
        missing_state.display().to_string()
    );
    assert_eq!(
        receipt["repository"],
        std::fs::canonicalize(&repository)
            .expect("canonical repository")
            .display()
            .to_string()
    );
    assert!(!destination.exists(), "the refusal must precede mutation");

    let next_command = receipt["nextCommand"].as_str().expect("next command");
    assert!(
        receipt["message"]
            .as_str()
            .expect("message")
            .contains(next_command),
        "human and machine guidance must agree: {receipt:?}"
    );
    let program = next_command
        .strip_prefix("riftri ")
        .expect("nextCommand invokes riftri");
    let quoted_binary =
        riftri_core::shell_quoted_path(std::path::Path::new(env!("CARGO_BIN_EXE_riftri")))
            .expect("the test binary path is representable");
    let unregister = Command::new("sh")
        .arg("-c")
        .arg(format!("{quoted_binary} {program}"))
        .current_dir(fixture.path())
        .output()
        .expect("run advertised unregister command");
    assert!(
        unregister.status.success(),
        "advertised command failed: {}",
        String::from_utf8_lossy(&unregister.stderr)
    );

    let retry = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add"])
        .arg(&destination)
        .args(["-b", "stale-state-receipt", "--repository"])
        .arg(&repository)
        .arg("--state-dir")
        .arg(&selected_state)
        .output()
        .expect("retry add after unregistering stale state");
    assert!(
        retry.status.success(),
        "the advertised command did not clear the blocker: {}",
        String::from_utf8_lossy(&retry.stderr)
    );
}

/// The legitimate case must keep working: a repository that has simply never
/// created Riftri state reports an all-clear and exits zero.
#[test]
fn a_repository_without_any_riftri_state_still_reports_an_all_clear() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    std::fs::create_dir(&repository).expect("create repository");
    git(&repository, &["init", "--quiet"]);

    let repair = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .arg("repair")
        .current_dir(&repository)
        .output()
        .expect("run riftri repair");

    assert!(
        repair.status.success(),
        "repair failed: {}",
        String::from_utf8_lossy(&repair.stderr)
    );
    assert!(
        String::from_utf8_lossy(&repair.stdout)
            .contains("No journaled operation needs manual attention")
    );
}

/// A durable prune journal frozen at intent-recorded, exactly as an
/// interrupted prune would leave it. No copy-on-write support is needed.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn write_pending_prune_journal(repository: &std::path::Path, state: &std::path::Path) {
    use std::os::unix::ffi::OsStrExt;

    let prunes = state.join("prunes");
    std::fs::create_dir_all(&prunes).expect("create prune journal directory");
    let journal = serde_json::json!({
        "format_version": 1,
        "operation_id": "prune-1",
        "repository": {
            "encoding": "unix-bytes",
            "units": std::fs::canonicalize(repository)
                .expect("canonical repository")
                .as_os_str()
                .as_bytes(),
        },
        "phase": "intent-recorded",
    });
    std::fs::write(
        prunes.join("prune-1.json"),
        serde_json::to_string_pretty(&journal).expect("encode prune journal"),
    )
    .expect("write prune journal");
}

/// The receipt must direct the caller to repair, and its `nextCommand` must be
/// the exact command the human-readable message names, with the state
/// directory holding the pending journal quoted as one shell argument.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn assert_pending_recovery_receipt(receipt: &serde_json::Value, state: &std::path::Path) {
    assert_eq!(receipt["schemaVersion"], 1);
    assert_eq!(receipt["outcome"], "failed");
    assert_eq!(receipt["code"], "recovery-pending");
    assert_eq!(receipt["category"], "operational");
    assert_eq!(receipt["cleanup"], "not-needed");
    assert_eq!(receipt["recovery"], "required");
    let next_command = receipt["nextCommand"].as_str().expect("next command");
    // Automation never has to parse the shell string: the directory is a
    // field. The command is that same directory, quoted.
    let reported = receipt["stateDirectory"].as_str().expect("state directory");
    assert_eq!(
        next_command,
        riftri_core::repair_command(std::path::Path::new(reported))
            .expect("the fixture path is representable")
    );
    assert_eq!(
        std::fs::canonicalize(reported).expect("receipt state directory exists"),
        std::fs::canonicalize(state).expect("fixture state directory exists")
    );
    assert!(
        receipt["message"]
            .as_str()
            .expect("message")
            .contains(next_command),
        "human guidance must name the same command as nextCommand"
    );
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn native_cow_supported(probe_path: &std::path::Path) -> bool {
    riftri_storage::probe_backends(probe_path)
        .iter()
        .any(|backend| {
            matches!(
                backend.kind,
                riftri_storage::BackendKind::ApfsClone | riftri_storage::BackendKind::Reflink
            ) && backend.status == riftri_storage::CapabilityStatus::Supported
        })
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn init_repository_with_commit(repository: &std::path::Path) {
    std::fs::create_dir(repository).expect("create repository");
    git(repository, &["init", "--quiet"]);
    git(repository, &["config", "user.name", "Riftri Tests"]);
    git(
        repository,
        &["config", "user.email", "riftri@example.invalid"],
    );
    git(repository, &["config", "core.autocrlf", "false"]);
    std::fs::write(repository.join("tracked.txt"), "tracked\n").expect("write tracked file");
    git(repository, &["add", "--", "tracked.txt"]);
    git(repository, &["commit", "--quiet", "-m", "initial"]);
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn add_managed_worktree(
    repository: &std::path::Path,
    destination: &std::path::Path,
    state: &std::path::Path,
) {
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "add"])
        .arg(destination)
        .args(["--detach", "HEAD", "--state-dir"])
        .arg(state)
        .current_dir(repository)
        .output()
        .expect("run riftri worktree add");
    assert!(
        output.status.success(),
        "worktree add failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn git(repository: &std::path::Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(arguments)
        .current_dir(repository)
        .status()
        .expect("run git");
    assert!(status.success(), "git {arguments:?} failed");
}

/// A Git stand-in that refuses `worktree <subcommand>` and then also fails
/// every `worktree list`, so the caller cannot tell whether anything changed.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn git_failing_then_inventory(directory: &std::path::Path, subcommand: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;

    let wrapper = directory.join(format!("git-failing-{subcommand}-then-inventory"));
    let marker = directory.join(format!("git-{subcommand}-was-refused"));
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nseen=\nfor arg in \"$@\"; do\n  if [ -n \"$seen\" ] && [ \"$arg\" = {subcommand} ]; then\n    : > '{marker}'\n    echo 'fatal: injected worktree {subcommand} failure' >&2\n    exit 128\n  fi\n  if [ -n \"$seen\" ] && [ \"$arg\" = list ] && [ -e '{marker}' ]; then\n    echo 'fatal: injected worktree list failure' >&2\n    exit 128\n  fi\n  [ \"$arg\" = worktree ] && seen=1\ndone\nexec \"$RIFTRI_TEST_REAL_GIT\" \"$@\"\n",
            marker = marker.display()
        ),
    )
    .expect("write failing Git stand-in");
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755))
        .expect("mark Git stand-in executable");
    wrapper
}

fn riftri_json_error(
    current_directory: &std::path::Path,
    arguments: &[&str],
) -> (serde_json::Value, Option<i32>) {
    run_riftri_json_error(
        Command::new(env!("CARGO_BIN_EXE_riftri")),
        current_directory,
        arguments,
    )
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn riftri_json_error_with_git(
    current_directory: &std::path::Path,
    arguments: &[&str],
    git: &std::path::Path,
) -> (serde_json::Value, Option<i32>) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_riftri"));
    command
        .env("RIFTRI_SHIM_ACTIVE", "1")
        .env("RIFTRI_REAL_GIT", git)
        .env("RIFTRI_TEST_REAL_GIT", real_git::real_git());
    run_riftri_json_error(command, current_directory, arguments)
}

fn run_riftri_json_error(
    mut command: Command,
    current_directory: &std::path::Path,
    arguments: &[&str],
) -> (serde_json::Value, Option<i32>) {
    let output = command
        .arg("--json-errors")
        .args(arguments)
        .current_dir(current_directory)
        .output()
        .expect("run Riftri with JSON failures enabled");
    assert!(
        !output.status.success(),
        "expected {arguments:?} to fail, stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let receipt = serde_json::from_slice(&output.stderr).unwrap_or_else(|error| {
        panic!(
            "stderr is one JSON receipt for {arguments:?}: {error}; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (receipt, output.status.code())
}

/// Every command that inspects a repository must classify "there is no
/// repository here" the same way. They did not: the worktree commands wrapped
/// the cause in a `WorktreeError`, while `status`, `gc`, and `repair` wrapped
/// it in an `ActivationError` that never reached the receipt mapping and fell
/// through to an operational default with an unknown cleanup. A harness
/// following that receipt retries a command whose answer cannot change.
#[test]
fn an_absent_repository_is_a_policy_failure_for_every_command() {
    let outside_repository = tempfile::tempdir().expect("temporary non-repository");
    let moved = outside_repository.path().join("moved");
    let view = outside_repository.path().join("view");
    let view = view.to_str().expect("UTF-8 fixture path");
    let moved = moved.to_str().expect("UTF-8 fixture path");

    for arguments in [
        &["status"][..],
        &["gc"][..],
        &["repair"][..],
        &["worktree", "list"][..],
        &["worktree", "prune"][..],
        &["worktree", "add", view, "-b", "feature/absent"][..],
        &["worktree", "remove", view][..],
        &["worktree", "compact", view][..],
        &["worktree", "move", view, moved][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .arg("--json-errors")
            .args(arguments)
            .current_dir(outside_repository.path())
            .output()
            .expect("run Riftri with JSON failures enabled");
        // `custom-harness.md` tells a runner to branch on the exit code before
        // parsing anything, so a policy receipt delivered with exit 1 would
        // still be retried. The code and the category must agree.
        assert_eq!(output.status.code(), Some(3), "{arguments:?}");
        let receipt: serde_json::Value = serde_json::from_slice(&output.stderr)
            .unwrap_or_else(|error| panic!("{arguments:?} receipt is not JSON: {error}"));
        assert_eq!(receipt["code"], "not-a-repository", "{arguments:?}");
        assert_eq!(receipt["category"], "policy", "{arguments:?}");
        assert_eq!(receipt["cleanup"], "not-needed", "{arguments:?}");
        assert_eq!(receipt["recovery"], "not-required", "{arguments:?}");
    }
}

/// A repository path that does not exist, or names a file, is the same caller
/// mistake as standing outside a repository — usually a typo. It used to be
/// reported as `could not start Git command "git"`, because the operating
/// system blames the program when a spawn's working directory is bad, which
/// sent people looking for a broken Git installation (#422).
#[test]
fn a_missing_or_file_repository_path_is_not_a_repository() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let missing = fixture.path().join("no-such-repository");
    let file = fixture.path().join("a-file");
    std::fs::write(&file, "not a repository\n").expect("write file");

    for path in [&missing, &file] {
        let path = path.to_str().expect("UTF-8 fixture path");
        let view = fixture.path().join("view");
        let view = view.to_str().expect("UTF-8 fixture path");
        for arguments in [
            &["status", "--repository", path][..],
            &["worktree", "list", "--repository", path][..],
            &[
                "worktree",
                "add",
                view,
                "-b",
                "feature/typo",
                "--repository",
                path,
            ][..],
            &["gc", path][..],
            &["repair", path][..],
            &["enable", path][..],
            &["disable", path][..],
        ] {
            let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
                .arg("--json-errors")
                .args(arguments)
                .current_dir(fixture.path())
                .output()
                .expect("run Riftri with JSON failures enabled");
            assert_eq!(output.status.code(), Some(3), "{arguments:?}");
            let receipt: serde_json::Value = serde_json::from_slice(&output.stderr)
                .unwrap_or_else(|error| panic!("{arguments:?} receipt is not JSON: {error}"));
            assert_eq!(receipt["code"], "not-a-repository", "{arguments:?}");
            assert_eq!(receipt["category"], "policy", "{arguments:?}");
            assert_eq!(receipt["cleanup"], "not-needed", "{arguments:?}");
            let message = receipt["message"].as_str().expect("message");
            assert!(
                !message.contains("could not start Git"),
                "{arguments:?} must not blame Git for a bad path: {message}"
            );
            assert!(
                message.contains(path),
                "{arguments:?} must name the path the caller gave: {message}"
            );
        }
    }
}

/// The counterpart: a repository Git accepts, where a Git command fails for a
/// real reason, must stay operational. Only Git's own "not a git repository"
/// verdict becomes a policy refusal — a damaged object store is still
/// something worth inspecting.
#[test]
fn a_git_failure_inside_a_real_repository_stays_operational() {
    let fixture = tempfile::tempdir().expect("temporary repository");
    let repository = fixture.path().join("repository");
    std::fs::create_dir_all(&repository).expect("create repository directory");
    for arguments in [
        &["init", "--quiet"][..],
        &["config", "user.name", "Riftri Tests"][..],
        &["config", "user.email", "riftri@example.invalid"][..],
        &["commit", "--quiet", "--allow-empty", "-m", "initial"][..],
    ] {
        assert!(
            Command::new("git")
                .args(arguments)
                .current_dir(&repository)
                .status()
                .expect("run git")
                .success(),
            "git {arguments:?} failed"
        );
    }
    // Git still discovers the repository; its objects are simply gone.
    for entry in std::fs::read_dir(repository.join(".git/objects")).expect("read object store") {
        let entry = entry.expect("read object store entry");
        if entry.file_type().expect("stat object entry").is_dir() {
            std::fs::remove_dir_all(entry.path()).expect("gut the object store");
        }
    }

    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .arg("--json-errors")
        .args(["worktree", "add"])
        .arg(fixture.path().join("view"))
        .args(["-b", "feature/damaged"])
        .current_dir(&repository)
        .output()
        .expect("run Riftri with JSON failures enabled");

    assert_eq!(output.status.code(), Some(1));
    let receipt: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("stderr is one JSON receipt");
    assert_eq!(receipt["code"], "git-failed");
    assert_eq!(receipt["category"], "operational");
}

fn git_in(directory: &std::path::Path, arguments: &[&str]) {
    let status = Command::new("git")
        .args(arguments)
        .current_dir(directory)
        .status()
        .expect("run git");
    assert!(status.success(), "git {arguments:?} failed");
}

fn repository_fixture(path: &std::path::Path, with_commit: bool) {
    std::fs::create_dir_all(path).expect("create repository directory");
    git_in(path, &["init", "--quiet"]);
    git_in(path, &["config", "user.name", "Riftri Tests"]);
    git_in(path, &["config", "user.email", "riftri@example.invalid"]);
    if with_commit {
        git_in(
            path,
            &["commit", "--quiet", "--allow-empty", "-m", "initial"],
        );
    }
}

/// Requests that cannot succeed as written — a branch name that is already
/// taken, a revision that names nothing, a repository with no commits, a
/// branch another worktree has checked out — are
/// caller mistakes, and retrying cannot help. They used to surface as Git
/// command failures: `git-failed`, operational, unknown cleanup (#425). An
/// agent re-running a task with the same branch name, or misspelling a ref,
/// was told to retry.
///
/// Each is now refused before anything is written, so the refusal is a policy
/// failure whose cleanup genuinely is not needed — no destination, no state
/// directory, no registration.
#[test]
fn requests_git_would_reject_are_refused_as_policy_before_anything_is_written() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    repository_fixture(&repository, true);
    git_in(&repository, &["branch", "taken"]);
    git_in(&repository, &["branch", "busy"]);
    let holder = fixture.path().join("holder");
    git_in(
        &repository,
        &[
            "worktree",
            "add",
            "--quiet",
            holder.to_str().expect("UTF-8 fixture path"),
            "busy",
        ],
    );
    let unborn = fixture.path().join("unborn");
    repository_fixture(&unborn, false);

    let absent_object_id = "1".repeat(40);
    let cases: [(&str, &std::path::Path, &[&str], &str); 7] = [
        (
            "invalid-branch-name",
            &repository,
            &["--branch=bad name"],
            "'bad name' is not a valid branch name",
        ),
        (
            "dash-branch-name",
            &repository,
            &["--branch=-x"],
            "'-x' is not a valid branch name",
        ),
        (
            "branch-exists",
            &repository,
            &["-b", "taken"],
            "already exists",
        ),
        (
            "missing-revision",
            &repository,
            &["-b", "fresh", "no-such-revision"],
            "does not name a commit",
        ),
        (
            "absent-object-id",
            &repository,
            &["--detach", &absent_object_id],
            "does not name a commit",
        ),
        ("no-commits", &unborn, &["-b", "fresh"], "no commits yet"),
        (
            "branch-checked-out",
            &repository,
            &["busy"],
            "already checked out",
        ),
    ];
    for (name, repo, extra, expected_message) in cases {
        let destination = fixture.path().join(format!("view-{name}"));
        let state = fixture.path().join(format!("state-{name}"));
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .args(["--json-errors", "worktree", "add"])
            .arg(&destination)
            .args(extra)
            .arg("--repository")
            .arg(repo)
            .arg("--state-dir")
            .arg(&state)
            .output()
            .expect("run Riftri");
        assert_eq!(output.status.code(), Some(3), "{name}");
        let receipt: serde_json::Value = serde_json::from_slice(&output.stderr)
            .unwrap_or_else(|error| panic!("{name} receipt is not JSON: {error}"));
        let expected_code = match name {
            "branch-exists" => "branch-already-exists",
            "branch-checked-out" => "branch-checked-out",
            _ => "invalid-request",
        };
        assert!(output.stdout.is_empty(), "{name}");
        assert_eq!(receipt["code"], expected_code, "{name}");
        assert_eq!(receipt["category"], "policy", "{name}");
        assert_eq!(receipt["cleanup"], "not-needed", "{name}");
        assert_eq!(receipt["recovery"], "not-required", "{name}");
        assert!(receipt["nextCommand"].is_null(), "{name}");
        let message = receipt["message"].as_str().expect("message");
        assert!(message.contains(expected_message), "{name}: {message}");
        assert!(!destination.exists(), "{name} created its destination");
        assert!(!state.exists(), "{name} created a state directory");
    }
    let registrations = Command::new("git")
        .args(["config", "--local", "--get-all", "riftri.stateDirectory"])
        .current_dir(&repository)
        .output()
        .expect("read registrations");
    assert!(
        registrations.stdout.is_empty(),
        "a refused add must not register a state directory"
    );
}

#[test]
fn occupied_destinations_have_a_distinct_policy_receipt_and_are_preserved() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    repository_fixture(&repository, true);
    for is_directory in [false, true] {
        let destination = fixture.path().join(format!("occupied-{is_directory}"));
        let state = fixture.path().join(format!("state-{is_directory}"));
        let existing_file = if is_directory {
            std::fs::create_dir(&destination).expect("create occupied directory");
            destination.join("keep.txt")
        } else {
            destination.clone()
        };
        std::fs::write(&existing_file, "keep this content").expect("create existing file");
        let (receipt, exit_code) = riftri_json_error(
            &repository,
            &[
                "worktree",
                "add",
                destination.to_str().unwrap(),
                "--detach",
                "HEAD",
                "--state-dir",
                state.to_str().unwrap(),
            ],
        );
        assert_eq!(exit_code, Some(3));
        assert_eq!(receipt["code"], "destination-exists");
        assert_eq!(receipt["category"], "policy");
        assert_eq!(receipt["cleanup"], "not-needed");
        assert_eq!(receipt["recovery"], "not-required");
        assert!(receipt["nextCommand"].is_null());
        assert_eq!(
            std::fs::read_to_string(existing_file).unwrap(),
            "keep this content"
        );
        assert!(
            !state.exists(),
            "a refused add must not create storage state"
        );
    }
}

/// The guard on the change above: a branch whose ref exists but whose commit
/// object is gone is repository damage, not a typo, and must stay an
/// operational failure worth inspecting. Only a name that resolves to nothing
/// at all may be called a caller mistake.
#[test]
fn an_unreadable_revision_stays_operational() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    repository_fixture(&repository, true);
    git_in(&repository, &["checkout", "--quiet", "-b", "side"]);
    git_in(
        &repository,
        &["commit", "--quiet", "--allow-empty", "-m", "side"],
    );
    git_in(&repository, &["checkout", "--quiet", "-"]);
    let side = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "side"])
            .current_dir(&repository)
            .output()
            .expect("resolve side")
            .stdout,
    )
    .expect("UTF-8 object id");
    let side = side.trim();
    let object = repository
        .join(".git/objects")
        .join(&side[..2])
        .join(&side[2..]);
    let mut permissions = std::fs::metadata(&object)
        .expect("loose object")
        .permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    permissions.set_readonly(false);
    std::fs::set_permissions(&object, permissions).expect("make object removable");
    std::fs::remove_file(&object).expect("remove the side commit object");

    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["--json-errors", "worktree", "add"])
        .arg(fixture.path().join("view"))
        .args(["-b", "from-side", "side", "--repository"])
        .arg(&repository)
        .arg("--state-dir")
        .arg(fixture.path().join("state"))
        .output()
        .expect("run Riftri");
    assert_eq!(output.status.code(), Some(1));
    let receipt: serde_json::Value =
        serde_json::from_slice(&output.stderr).expect("stderr is one JSON receipt");
    assert_eq!(receipt["category"], "operational");
    assert_ne!(receipt["code"], "invalid-request");
}

/// Make every entry under `root` writable, so a managed view — whose files
/// are write-protected clones — can be deleted the way a caller would.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn make_writable(root: &std::path::Path) {
    let mut stack = vec![root.to_path_buf()];
    while let Some(path) = stack.pop() {
        if let Ok(metadata) = std::fs::symlink_metadata(&path) {
            if metadata.file_type().is_symlink() {
                continue;
            }
            let mut permissions = metadata.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            let _ = std::fs::set_permissions(&path, permissions);
            if metadata.is_dir()
                && let Ok(entries) = std::fs::read_dir(&path)
            {
                stack.extend(entries.flatten().map(|entry| entry.path()));
            }
        }
    }
}

/// A managed worktree deleted outside Riftri — agents commonly `rm -rf` one —
/// leaves an active add journal that keeps its immutable base in use, so `gc`
/// can never reclaim it. `riftri repair` retires that journal (#336), but
/// `remove`, `move`, and `compact` reported the missing path as an
/// operational `filesystem-io-failed` pointing at `riftri status`, so nothing
/// led a caller to the fix.
///
/// Each now refuses with a `recovery-pending` receipt naming `riftri repair`,
/// and following it frees the base. A path that was never managed is a plain
/// policy refusal instead.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_managed_worktree_deleted_outside_riftri_points_at_repair() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    if !native_cow_supported(fixture.path()) {
        return;
    }
    let repository = fixture.path().join("repository");
    let state = fixture.path().join("state");
    init_repository_with_commit(&repository);
    let state_arg = state.to_str().unwrap();

    let views = ["removed", "moved", "compacted"].map(|name| fixture.path().join(name));
    for view in &views {
        add_managed_worktree(&repository, view, &state);
    }
    for view in &views {
        make_writable(view);
        std::fs::remove_dir_all(view).expect("delete the managed view outside Riftri");
    }
    let elsewhere = fixture.path().join("elsewhere");

    let requests: [Vec<&str>; 3] = [
        vec![
            "worktree",
            "remove",
            views[0].to_str().unwrap(),
            "--state-dir",
            state_arg,
        ],
        vec![
            "worktree",
            "move",
            views[1].to_str().unwrap(),
            elsewhere.to_str().unwrap(),
            "--state-dir",
            state_arg,
        ],
        vec![
            "worktree",
            "compact",
            views[2].to_str().unwrap(),
            "--state-dir",
            state_arg,
        ],
    ];
    for arguments in &requests {
        let (receipt, exit_code) = riftri_json_error(&repository, arguments);
        assert_eq!(exit_code, Some(1), "{arguments:?}");
        assert_eq!(receipt["code"], "recovery-pending", "{arguments:?}");
        assert_eq!(receipt["recovery"], "required", "{arguments:?}");
        let next = receipt["nextCommand"].as_str().expect("next command");
        assert!(
            next.starts_with("riftri repair --state-dir"),
            "{arguments:?}: {next}"
        );
    }

    // A path that was never a managed worktree is a caller mistake.
    let never = fixture.path().join("never-existed");
    let (receipt, exit_code) = riftri_json_error(
        &repository,
        &[
            "worktree",
            "remove",
            never.to_str().unwrap(),
            "--state-dir",
            state_arg,
        ],
    );
    assert_eq!(exit_code, Some(3));
    assert_eq!(receipt["code"], "invalid-request");
    assert_eq!(receipt["category"], "policy");
    assert_eq!(receipt["cleanup"], "not-needed");

    // Following the receipt retires the journals and frees the base for gc.
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["repair", "--state-dir", state_arg])
        .current_dir(&repository)
        .output()
        .expect("run riftri repair");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["gc", "--json", "--state-dir", state_arg])
        .current_dir(&repository)
        .output()
        .expect("run riftri gc");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let plan: serde_json::Value = serde_json::from_slice(&output.stdout).expect("gc JSON");
    let eligible = plan["candidates"]
        .as_array()
        .map(Vec::len)
        .unwrap_or_else(|| panic!("gc report has no candidates array: {plan}"));
    assert_eq!(
        eligible, 1,
        "the base the deleted views held must become collectable: {plan}"
    );
}

/// `worktree add` creates missing leading directories the way Git does
/// (#423), but only once the request has passed validation — a refusal must
/// still leave nothing behind, parents included. Git itself refuses a taken
/// branch before creating anything.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn a_refused_add_into_missing_parents_creates_nothing() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    init_repository_with_commit(&repository);
    git(&repository, &["branch", "taken"]);
    let state = fixture.path().join("state");

    let parent = fixture.path().join("agents").join("task-1");
    let (receipt, exit_code) = riftri_json_error(
        &repository,
        &[
            "worktree",
            "add",
            parent.join("wt").to_str().unwrap(),
            "-b",
            "taken",
            "--state-dir",
            state.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code, Some(3));
    assert_eq!(receipt["code"], "branch-already-exists");
    assert!(
        !fixture.path().join("agents").exists(),
        "a refused add created parents"
    );
    assert!(!state.exists(), "a refused add created a state directory");

    // An existing ancestor that is a file cannot hold a worktree; Git fails
    // with "Not a directory". Still a policy refusal, still nothing created.
    let file = fixture.path().join("a-file");
    std::fs::write(&file, "not a directory\n").expect("write file");
    let (receipt, exit_code) = riftri_json_error(
        &repository,
        &[
            "worktree",
            "add",
            file.join("sub").join("wt").to_str().unwrap(),
            "-b",
            "fresh",
            "--state-dir",
            state.to_str().unwrap(),
        ],
    );
    assert_eq!(exit_code, Some(3));
    assert_eq!(receipt["code"], "invalid-request");
    assert_eq!(receipt["cleanup"], "not-needed");
    assert!(file.is_file(), "the file must be untouched");
    assert!(!state.exists());
}

/// A bare repository has no working tree, but inspecting and repairing its
/// Riftri state never needs one. Changing Git interception requires a
/// working tree and returns a policy receipt in a bare repository (#425).
#[test]
fn a_bare_repository_is_inspected_and_only_activation_is_refused() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let bare = fixture.path().join("bare.git");
    std::fs::create_dir(&bare).expect("create bare repository directory");
    git(&bare, &["init", "--quiet", "--bare"]);

    for arguments in [
        &["status"][..],
        &["history"][..],
        &["gc"][..],
        &["repair"][..],
        &["worktree", "list"][..],
    ] {
        let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
            .arg("--json-errors")
            .args(arguments)
            .current_dir(&bare)
            .output()
            .expect("run Riftri in a bare repository");
        assert!(
            output.status.success(),
            "{arguments:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }

    for command in ["enable", "disable"] {
        let (receipt, exit_code) = riftri_json_error(&bare, &[command]);
        assert_eq!(exit_code, Some(3), "{command}: {receipt}");
        assert_eq!(receipt["code"], "bare-repository", "{command}");
        assert_eq!(receipt["category"], "policy", "{command}");
        assert_eq!(receipt["cleanup"], "not-needed", "{command}");
        assert!(receipt["nextCommand"].is_null(), "{command}: {receipt}");
    }
}

/// A `--state-dir` that names a regular file or a symbolic link is a caller
/// mistake: Riftri never follows a link for its own state, and no command can
/// turn a file into a state directory. `status`, `gc`, and `repair` reported
/// `journal-failed` with `recovery: required`, sending a harness back and
/// forth between `repair` and `status` on the same file; `worktree add`
/// blamed the volume probe or said "File exists" (#425).
#[cfg(unix)]
#[test]
fn a_state_path_that_is_not_a_directory_is_a_policy_refusal() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    init_repository_with_commit(&repository);
    let file = fixture.path().join("state-file");
    std::fs::write(&file, "not a directory\n").expect("write state file");
    let dangling = fixture.path().join("state-link");
    std::os::unix::fs::symlink(fixture.path().join("nowhere"), &dangling)
        .expect("create dangling state link");
    // A path that runs through a regular file is the same mistake; it
    // reported `filesystem-io-failed` ("Not a directory") and so invited a
    // retry.
    let under_file = file.join("state");

    for (state, untouched) in [(&file, &file), (&dangling, &dangling), (&under_file, &file)] {
        let state_arg = state.to_str().unwrap();
        let view = fixture.path().join("view");
        let view_arg = view.to_str().unwrap();
        for arguments in [
            &["status", "--state-dir", state_arg][..],
            &["gc", "--state-dir", state_arg][..],
            &["repair", "--state-dir", state_arg][..],
            &[
                "worktree",
                "add",
                view_arg,
                "-b",
                "state-test",
                "--state-dir",
                state_arg,
            ][..],
        ] {
            let (receipt, exit_code) = riftri_json_error(&repository, arguments);
            assert_eq!(exit_code, Some(3), "{arguments:?}: {receipt}");
            assert_eq!(receipt["code"], "invalid-state-directory", "{arguments:?}");
            assert_eq!(receipt["category"], "policy", "{arguments:?}");
            assert_eq!(receipt["cleanup"], "not-needed", "{arguments:?}");
            assert!(receipt["nextCommand"].is_null(), "{arguments:?}: {receipt}");
            let message = receipt["message"].as_str().expect("message");
            assert!(message.contains(state_arg), "{arguments:?}: {message}");
            assert!(!view.exists(), "{arguments:?} created the destination");
        }
        assert!(
            std::fs::symlink_metadata(untouched).is_ok(),
            "the state path itself must be left untouched"
        );
    }
}

/// `rm -rf <worktree> && git worktree prune` is the standard cleanup idiom.
/// Prune deliberately never touches a managed worktree, so with one deleted
/// outside Riftri it refused — "missing or not registered; prune was not run"
/// — with nothing to act on, although `riftri repair` retires exactly that
/// stale journal (#437). The refusal now names the repair, and following it
/// lets prune run.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn prune_after_a_managed_worktree_was_deleted_points_at_repair() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    if !native_cow_supported(fixture.path()) {
        return;
    }
    let repository = fixture.path().join("repository");
    let state = fixture.path().join("state");
    let view = fixture.path().join("deleted-view");
    init_repository_with_commit(&repository);
    add_managed_worktree(&repository, &view, &state);
    make_writable(&view);
    std::fs::remove_dir_all(&view).expect("delete the managed view outside Riftri");
    let state_arg = state.to_str().unwrap();

    let (receipt, exit_code) = riftri_json_error(
        &repository,
        &["worktree", "prune", "--state-dir", state_arg],
    );
    assert_eq!(exit_code, Some(1), "{receipt}");
    assert_eq!(receipt["code"], "recovery-pending", "{receipt}");
    assert_eq!(receipt["recovery"], "required");
    let next = receipt["nextCommand"].as_str().expect("next command");
    assert!(next.starts_with("riftri repair --state-dir"), "{next}");
    assert!(
        receipt["message"]
            .as_str()
            .unwrap()
            .contains("riftri repair"),
        "the human message must name the same command: {receipt}"
    );

    let repaired = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["repair", "--state-dir", state_arg])
        .current_dir(&repository)
        .output()
        .expect("run riftri repair");
    assert!(
        repaired.status.success(),
        "{}",
        String::from_utf8_lossy(&repaired.stderr)
    );
    let pruned = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "prune", "--state-dir", state_arg])
        .current_dir(&repository)
        .output()
        .expect("run riftri worktree prune");
    assert!(
        pruned.status.success(),
        "prune must succeed once repair retired the journal: {}",
        String::from_utf8_lossy(&pruned.stderr)
    );
}

/// The other case the same refusal covered: the managed worktree still exists
/// but Git's registration for it was deleted by hand. `riftri repair` does not
/// resolve that, so the refusal must not suggest it — pointing at a command
/// that does nothing is what #415 fixed elsewhere.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn prune_with_an_unregistered_managed_worktree_does_not_suggest_repair() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    if !native_cow_supported(fixture.path()) {
        return;
    }
    let repository = fixture.path().join("repository");
    let state = fixture.path().join("state");
    let view = fixture.path().join("unregistered-view");
    init_repository_with_commit(&repository);
    add_managed_worktree(&repository, &view, &state);
    let admin = Command::new("git")
        .args(["rev-parse", "--absolute-git-dir"])
        .current_dir(&view)
        .output()
        .expect("locate the worktree's Git directory");
    let admin = String::from_utf8(admin.stdout).expect("UTF-8 path");
    std::fs::remove_dir_all(admin.trim()).expect("delete Git's registration");

    let (receipt, exit_code) = riftri_json_error(
        &repository,
        &["worktree", "prune", "--state-dir", state.to_str().unwrap()],
    );
    assert_eq!(exit_code, Some(3), "{receipt}");
    assert_eq!(receipt["code"], "invalid-request", "{receipt}");
    assert!(receipt["nextCommand"].is_null(), "{receipt}");
    assert!(
        receipt["message"]
            .as_str()
            .unwrap()
            .contains("Git no longer lists"),
        "{receipt}"
    );
    assert!(view.is_dir(), "the managed view must be left alone");
}

/// `riftri exec --worktree` that does not name a registered worktree root is a
/// caller mistake: nothing was started and retrying cannot help. It reported
/// `command-failed`/operational with `cleanup: unknown` and exit 1, the same
/// misclassification #396, #425 and #510 removed from the other commands.
#[cfg(unix)]
#[test]
fn an_invalid_exec_worktree_binding_is_a_policy_refusal() {
    let fixture = tempfile::tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    init_repository_with_commit(&repository);
    let subdirectory = repository.join("sub");
    std::fs::create_dir(&subdirectory).expect("create subdirectory");
    let file = fixture.path().join("file");
    std::fs::write(&file, "not a directory\n").expect("write file");
    let not_repository = fixture.path().join("plain");
    std::fs::create_dir(&not_repository).expect("create plain directory");
    let marker = fixture.path().join("ran");
    let command = format!("touch '{}'", marker.display());

    for binding in [
        subdirectory,
        fixture.path().join("missing"),
        file,
        not_repository,
        repository.join(".git"),
        repository.join(".git/objects"),
    ] {
        let binding_arg = binding.to_str().unwrap();
        let arguments = [
            "exec",
            "--worktree",
            binding_arg,
            "--",
            "/bin/sh",
            "-c",
            command.as_str(),
        ];
        let (receipt, exit_code) = riftri_json_error(&repository, &arguments);
        assert_eq!(exit_code, Some(3), "{binding_arg}: {receipt}");
        assert_eq!(
            receipt["code"], "invalid-worktree-binding",
            "{binding_arg}: {receipt}"
        );
        assert_eq!(receipt["category"], "policy", "{binding_arg}");
        assert_eq!(receipt["cleanup"], "not-needed", "{binding_arg}");
        assert_eq!(receipt["recovery"], "not-required", "{binding_arg}");
        assert!(!marker.exists(), "{binding_arg}: the command must not run");
    }
}

/// Removal and move no longer list Git's worktrees before reading Riftri's
/// own state; the one listing they keep runs once the worktree is claimed.
/// So when that listing would fail, a path Riftri does not manage is refused
/// as the caller's mistake it is, rather than as the Git failure that used to
/// be reported first, and a managed worktree still reports the Git failure.
/// Either way nothing is journaled or changed.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[test]
fn an_unmanaged_path_is_refused_before_a_failing_worktree_listing() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    if !native_cow_supported(fixture.path()) {
        return;
    }
    let repository = fixture.path().join("repository");
    let state = fixture.path().join("state");
    let managed = fixture.path().join("managed");
    let plain = fixture.path().join("plain");
    init_repository_with_commit(&repository);
    add_managed_worktree(&repository, &managed, &state);
    git(
        &repository,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            plain.to_str().unwrap(),
        ],
    );
    // Git cannot read a lock reason that is a directory, so every
    // `git worktree list` now fails while repository inspection still works.
    let lock_reason = repository.join(".git/worktrees/plain/locked");
    std::fs::create_dir(&lock_reason).expect("break the worktree listing");
    let state_arg = state.to_str().unwrap();

    for arguments in [
        vec!["worktree", "remove", plain.to_str().unwrap()],
        vec![
            "worktree",
            "move",
            plain.to_str().unwrap(),
            fixture.path().join("plain-moved").to_str().unwrap(),
        ],
    ] {
        let mut arguments = arguments;
        arguments.extend(["--state-dir", state_arg]);
        let (receipt, exit_code) = riftri_json_error(&repository, &arguments);
        assert_eq!(exit_code, Some(3), "{arguments:?}: {receipt}");
        assert_eq!(receipt["code"], "invalid-request", "{receipt}");
        assert_eq!(receipt["cleanup"], "not-needed", "{receipt}");
        assert!(
            receipt["message"]
                .as_str()
                .unwrap()
                .contains("is not an active Riftri-managed worktree"),
            "{receipt}"
        );
    }
    for arguments in [
        vec!["worktree", "remove", managed.to_str().unwrap()],
        vec![
            "worktree",
            "move",
            managed.to_str().unwrap(),
            fixture.path().join("managed-moved").to_str().unwrap(),
        ],
    ] {
        let mut arguments = arguments;
        arguments.extend(["--state-dir", state_arg]);
        let (receipt, exit_code) = riftri_json_error(&repository, &arguments);
        assert_eq!(exit_code, Some(1), "{arguments:?}: {receipt}");
        assert_eq!(receipt["code"], "git-failed", "{receipt}");
        assert!(
            receipt["message"].as_str().unwrap().contains("locked"),
            "{receipt}"
        );
    }

    std::fs::remove_dir(&lock_reason).expect("repair the worktree listing");
    assert!(plain.is_dir() && managed.is_dir());
    assert!(!fixture.path().join("plain-moved").exists());
    assert!(!fixture.path().join("managed-moved").exists());
    for journals in ["removals", "moves"] {
        let directory = state.join(journals);
        assert!(
            !directory.exists()
                || std::fs::read_dir(&directory)
                    .expect("read journal directory")
                    .next()
                    .is_none(),
            "{journals} must stay empty"
        );
    }
    let removed = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["worktree", "remove", managed.to_str().unwrap()])
        .args(["--state-dir", state_arg])
        .current_dir(&repository)
        .output()
        .expect("run riftri worktree remove");
    assert!(
        removed.status.success(),
        "the refused removal must leave the worktree removable: {}",
        String::from_utf8_lossy(&removed.stderr)
    );
}
