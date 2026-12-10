//! A reader that closes stdout early (`riftri … | head`, or `| less` then `q`)
//! must not crash the command. Rust ignores SIGPIPE, so an unhandled write to a
//! closed pipe would panic with `BrokenPipe` and abort with code 101; the CLI
//! instead exits cleanly. Both the human renderer and the machine (`--json`)
//! path share that handling, so both are exercised here. A closed stderr is
//! covered at the end: the command finishes and keeps its own exit code.

use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

mod support;

// Spawn the command with the read end of its stdout already closed, so the very
// first byte it writes hits a broken pipe regardless of buffering. stderr is
// drained concurrently to keep the child from blocking.
fn run_with_closed_stdout(args: &[&str]) -> (Option<i32>, bool, String) {
    let directory = support::writable_tempdir().expect("fixture directory");
    let mut child = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(args)
        .current_dir(directory.path())
        .env("TERM", "xterm-256color")
        .env_remove("NO_COLOR")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn riftri");

    // Dropping our only handle to the read end closes the pipe for the child.
    drop(child.stdout.take());

    let mut stderr = String::new();
    child
        .stderr
        .take()
        .expect("captured stderr")
        .read_to_string(&mut stderr)
        .expect("read riftri stderr");
    let status = child.wait().expect("await riftri");
    let panicked = stderr.contains("panicked") || stderr.contains("BrokenPipe");
    (status.code(), panicked, stderr)
}

#[test]
fn human_output_exits_cleanly_when_the_reader_closes_the_pipe() {
    let (code, panicked, stderr) = run_with_closed_stdout(&["backends", ".", "--plain"]);
    assert!(
        !panicked,
        "human output panicked on a broken pipe: {stderr}"
    );
    // 101 is Rust's panic/abort exit code; a clean broken-pipe exit is 0.
    assert_eq!(code, Some(0), "expected a clean exit, stderr: {stderr}");
}

#[test]
fn machine_output_exits_cleanly_when_the_reader_closes_the_pipe() {
    let (code, panicked, stderr) = run_with_closed_stdout(&["doctor", "--json"]);
    assert!(
        !panicked,
        "machine output panicked on a broken pipe: {stderr}"
    );
    assert_eq!(code, Some(0), "expected a clean exit, stderr: {stderr}");
}

// Shell completions (`clap_complete::generate`) render into a buffer and go out
// the same broken-pipe-safe path; a closed reader must not abort with 101.
#[test]
fn completions_exit_cleanly_when_the_reader_closes_the_pipe() {
    for shell in ["bash", "zsh", "fish", "powershell"] {
        let (code, panicked, stderr) = run_with_closed_stdout(&["completions", shell]);
        assert!(
            !panicked,
            "completions {shell} panicked on a broken pipe: {stderr}"
        );
        assert_eq!(
            code,
            Some(0),
            "completions {shell} expected a clean exit, stderr: {stderr}"
        );
    }
}

// Shell hooks are `eval`/`source`d; their byte-exact output now flows through the
// broken-pipe-safe path, so a closed reader is a clean stop, not a panic.
// The sh/bash/zsh hook is only emitted on Unix; on Windows the command errors
// before any write, so this POSIX-shell broken-pipe case is Unix-gated. The
// cross-platform broken-pipe path is covered by the completions test above.
#[cfg(unix)]
#[test]
fn shell_hook_exits_cleanly_when_the_reader_closes_the_pipe() {
    // Exercise the POSIX shells whose hook text actually reaches the pipe.
    for shell in ["bash", "zsh", "sh"] {
        let (code, panicked, stderr) = run_with_closed_stdout(&["shell", "hook", shell]);
        assert!(
            !panicked,
            "shell hook {shell} panicked on a broken pipe: {stderr}"
        );
        assert_eq!(
            code,
            Some(0),
            "shell hook {shell} expected a clean exit, stderr: {stderr}"
        );
    }
}

// Deactivation output shares the same path as the hook; verify it too exits
// cleanly rather than panicking when the reader closes the pipe.
#[cfg(unix)]
#[test]
fn shell_deactivate_exits_cleanly_when_the_reader_closes_the_pipe() {
    // sh/bash/zsh deactivation is Unix-only; use the POSIX shells here.
    for shell in ["bash", "zsh", "sh"] {
        let (code, panicked, stderr) = run_with_closed_stdout(&["shell", "deactivate", shell]);
        assert!(
            !panicked,
            "shell deactivate {shell} panicked on a broken pipe: {stderr}"
        );
        assert_eq!(
            code,
            Some(0),
            "shell deactivate {shell} expected a clean exit, stderr: {stderr}"
        );
    }
}

// Stderr carries progress, errors, `--json-errors` receipts, and the Git
// shim's notices. When its reader is gone, `eprintln!` panicked: an add
// stopped after recording its intent, leaving a pending journal for `repair`,
// and every exit code became 101. A failed stderr write is ignored instead.

/// Run Riftri with the read end of its stderr closed before it starts, so
/// every stderr write fails. Returns the exit code and stdout.
fn run_with_closed_stderr(directory: &Path, args: &[&str]) -> (Option<i32>, String) {
    let (reader, writer) = std::io::pipe().expect("create stderr pipe");
    drop(reader);
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(args)
        .current_dir(directory)
        .env_remove("RIFTRI_WORKTREE_METADATA")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(writer)
        .output()
        .expect("run riftri");
    (
        output.status.code(),
        String::from_utf8_lossy(&output.stdout).into_owned(),
    )
}

fn exit_code_with_open_stderr(directory: &Path, args: &[&str]) -> Option<i32> {
    Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(args)
        .current_dir(directory)
        .env_remove("RIFTRI_WORKTREE_METADATA")
        .stdin(Stdio::null())
        .output()
        .expect("run riftri")
        .status
        .code()
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .args(args)
        .current_dir(directory)
        .output()
        .expect("run Git fixture command");
    assert!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn initialize_repository(repository: &Path) {
    std::fs::create_dir(repository).expect("create repository");
    git(repository, &["init", "--quiet", "--initial-branch=main"]);
    git(repository, &["config", "user.name", "Riftri Tests"]);
    git(
        repository,
        &["config", "user.email", "riftri@example.invalid"],
    );
    git(repository, &["config", "core.autocrlf", "false"]);
    std::fs::write(repository.join("tracked.txt"), "base\n").expect("write tracked file");
    git(repository, &["add", "--", "tracked.txt"]);
    git(repository, &["commit", "--quiet", "-m", "initial"]);
}

fn json_report(repository: &Path, args: &[&str]) -> serde_json::Value {
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(args)
        .current_dir(repository)
        .output()
        .expect("run riftri report");
    assert!(
        output.status.success(),
        "riftri {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("parse JSON report")
}

fn copy_on_write_available(repository: &Path, destination: &Path) -> bool {
    let doctor = json_report(
        repository,
        &[
            "doctor",
            "--destination",
            destination.to_str().expect("UTF-8 fixture path"),
            "--json",
        ],
    );
    if !doctor["destination_readiness"]["backend"].is_null() {
        return true;
    }
    for required in ["RIFTRI_REQUIRE_REFLINK", "RIFTRI_REQUIRE_OVERLAYFS"] {
        assert_ne!(
            std::env::var_os(required).as_deref(),
            Some(std::ffi::OsStr::new("1")),
            "{required}=1 but doctor selected no backend: {doctor}"
        );
    }
    eprintln!("skipping: no copy-on-write backend for this volume");
    false
}

fn operation_count(repository: &Path, key: &str) -> u64 {
    json_report(repository, &["status", "--json"])["operations"][key]
        .as_u64()
        .unwrap_or_else(|| panic!("status reports no operations.{key}"))
}

#[test]
fn add_and_remove_finish_when_the_reader_closes_stderr() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    initialize_repository(&repository);
    let view = fixture.path().join("view");
    if !copy_on_write_available(&repository, &view) {
        return;
    }
    let view_argument = view.to_str().expect("UTF-8 fixture path");

    // Progress is on: phase lines are the first writes to the closed stderr.
    let (code, stdout) = run_with_closed_stderr(
        &repository,
        &["worktree", "add", view_argument, "-b", "feature", "main"],
    );
    assert_eq!(code, Some(0), "add must finish; stdout: {stdout}");
    assert!(stdout.contains("Created"), "add receipt missing: {stdout}");
    assert_eq!(
        std::fs::read_to_string(view.join("tracked.txt")).expect("read view file"),
        "base\n"
    );
    assert!(git(&view, &["status", "--porcelain"]).is_empty());
    assert_eq!(operation_count(&repository, "pending_adds"), 0);
    assert_eq!(operation_count(&repository, "active_views"), 1);

    let (code, stdout) =
        run_with_closed_stderr(&repository, &["worktree", "remove", view_argument]);
    assert_eq!(code, Some(0), "remove must finish; stdout: {stdout}");
    assert!(!view.exists());
    assert_eq!(operation_count(&repository, "pending_removals"), 0);
    assert_eq!(operation_count(&repository, "active_views"), 0);
}

/// A failure still exits with its own code, in human and `--json-errors`
/// form, instead of the 101 a panicking error report produced.
#[test]
fn failures_keep_their_exit_codes_when_the_reader_closes_stderr() {
    let directory = support::writable_tempdir().expect("fixture directory");
    for args in [
        &["worktree", "add", "../view", "-b", "feature", "main"][..],
        &[
            "--json-errors",
            "worktree",
            "add",
            "../view",
            "-b",
            "feature",
            "main",
        ][..],
        &["--json-errors", "worktree", "add", "--no-such-flag"][..],
        &["worktree", "add", "--no-such-flag"][..],
    ] {
        let expected = exit_code_with_open_stderr(directory.path(), args);
        assert!(
            matches!(expected, Some(2 | 3)),
            "fixture should fail as a usage error or refusal, got {expected:?} for {args:?}"
        );
        let (code, _) = run_with_closed_stderr(directory.path(), args);
        assert_eq!(code, expected, "{args:?}");
    }
}

/// The process-scoped Git shim reports a finished add on stderr. Its worktree
/// exists by then, so a closed stderr must not turn success into 101.
#[cfg(unix)]
#[test]
fn shim_notice_does_not_fail_a_finished_add_when_the_reader_closes_stderr() {
    let fixture = support::writable_tempdir().expect("fixture directory");
    let repository = fixture.path().join("repository");
    initialize_repository(&repository);
    let view = fixture.path().join("shim-view");
    if !copy_on_write_available(&repository, &view) {
        return;
    }
    let enable = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .arg("enable")
        .current_dir(&repository)
        .output()
        .expect("run riftri enable");
    assert!(
        enable.status.success(),
        "riftri enable failed: {}",
        String::from_utf8_lossy(&enable.stderr)
    );
    let view_argument = view.to_str().expect("UTF-8 fixture path");

    let (code, stdout) = run_with_closed_stderr(
        &repository,
        &[
            "exec",
            "--",
            "git",
            "worktree",
            "add",
            view_argument,
            "-b",
            "feature",
            "main",
        ],
    );
    assert_eq!(code, Some(0), "stdout: {stdout}");
    assert!(view.join("tracked.txt").is_file());
    assert_eq!(operation_count(&repository, "pending_adds"), 0);
    assert_eq!(operation_count(&repository, "active_views"), 1);
}
