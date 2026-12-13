#![cfg(any(target_os = "macos", target_os = "linux"))]

//! An add's four independent read-only Git queries (`worktree list`,
//! `config`, `--version`, and `ls-tree -r`) run at the same time, yet the
//! first refusal or error is still the one the sequential order produced.

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[path = "support/real_git.rs"]
mod real_git;

const QUERIES: [&str; 4] = ["worktree-list", "config", "version", "ls-tree"];

/// A Git stand-in that logs when each of the four queries starts and exits,
/// optionally sleeps inside them, and fails the ones named in
/// `RIFTRI_TEST_FAIL`. Everything else runs the real Git untouched.
const STAND_IN: &str = r#"#!/bin/sh
case "$1 $2" in
  "worktree list") query=worktree-list ;;
  "config --null") query=config ;;
  "--version ") query=version ;;
  "ls-tree -r") query=ls-tree ;;
  *) exec "$RIFTRI_TEST_REAL_GIT" "$@" ;;
esac
echo "start $query" >> "$RIFTRI_TEST_GIT_LOG"
[ -n "$RIFTRI_TEST_SLOW" ] && sleep 1
case " $RIFTRI_TEST_FAIL " in
  *" $query "*)
    echo "end $query" >> "$RIFTRI_TEST_GIT_LOG"
    echo "fatal: injected $query failure" >&2
    exit 128
    ;;
esac
"$RIFTRI_TEST_REAL_GIT" "$@"
status=$?
echo "end $query" >> "$RIFTRI_TEST_GIT_LOG"
exit $status
"#;

struct Fixture {
    directory: tempfile::TempDir,
    stand_in: PathBuf,
    real_git: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("fixture directory");
        let repository = directory.path().join("repository");
        fs::create_dir(&repository).expect("create repository");
        for arguments in [
            &["init", "--quiet"][..],
            &["config", "user.name", "Riftri Tests"][..],
            &["config", "user.email", "riftri@example.invalid"][..],
            &["config", "core.autocrlf", "false"][..],
        ] {
            git(&repository, arguments);
        }
        fs::write(repository.join("tracked.txt"), "tracked\n").expect("write tracked file");
        git(&repository, &["add", "--all"]);
        git(&repository, &["commit", "--quiet", "-m", "initial"]);
        let stand_in = directory.path().join("git");
        fs::write(&stand_in, STAND_IN).expect("write Git stand-in");
        fs::set_permissions(&stand_in, fs::Permissions::from_mode(0o755))
            .expect("mark Git stand-in executable");
        Self {
            directory,
            stand_in,
            real_git: real_git::real_git(),
        }
    }

    fn repository(&self) -> PathBuf {
        self.directory.path().join("repository")
    }

    fn log(&self) -> PathBuf {
        self.directory.path().join("queries")
    }

    fn add(&self, destination: &Path, slow: bool, fail: &str) -> Output {
        Command::new(env!("CARGO_BIN_EXE_riftri"))
            .arg("--json-errors")
            .args(["worktree", "add", "--no-progress"])
            .arg(destination)
            .args(["--detach", "HEAD", "--state-dir"])
            .arg(self.directory.path().join("state"))
            .current_dir(self.repository())
            .env("RIFTRI_SHIM_ACTIVE", "1")
            .env("RIFTRI_REAL_GIT", &self.stand_in)
            .env_remove("RIFTRI_BYPASS")
            .env("RIFTRI_TEST_REAL_GIT", &self.real_git)
            .env("RIFTRI_TEST_GIT_LOG", self.log())
            .env("RIFTRI_TEST_SLOW", if slow { "1" } else { "" })
            .env("RIFTRI_TEST_FAIL", fail)
            .output()
            .expect("run Riftri CLI")
    }
}

fn git(path: &Path, arguments: &[&str]) {
    let output = Command::new("git")
        .args(arguments)
        .current_dir(path)
        .output()
        .expect("run fixture command");
    assert!(
        output.status.success(),
        "git {arguments:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn failure_receipt(output: &Output) -> serde_json::Value {
    assert!(
        !output.status.success(),
        "expected the add to fail, stdout: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice(&output.stderr).unwrap_or_else(|error| {
        panic!(
            "stderr is one JSON receipt: {error}; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

#[test]
fn add_runs_its_independent_read_only_queries_at_the_same_time() {
    let fixture = Fixture::new();
    // The add may still be refused later on a volume without copy-on-write
    // support; all four queries run before any backend is probed.
    let output = fixture.add(&fixture.directory.path().join("view"), true, "");
    let log = fs::read_to_string(fixture.log()).unwrap_or_else(|error| {
        panic!(
            "read the query log: {error}; stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    let events = log.lines().collect::<Vec<_>>();
    let position = |event: String| {
        events
            .iter()
            .position(|line| *line == event)
            .unwrap_or_else(|| panic!("`{event}` is missing from the query log:\n{log}"))
    };
    let last_start = QUERIES
        .iter()
        .map(|query| position(format!("start {query}")))
        .max()
        .unwrap();
    let first_end = QUERIES
        .iter()
        .map(|query| position(format!("end {query}")))
        .min()
        .unwrap();
    // Every query starts before any of them exits, so all four intervals
    // overlap. The order of the log lines proves it without timing.
    assert!(
        last_start < first_end,
        "the read-only queries ran one after another:\n{log}"
    );
}

#[test]
fn a_registered_destination_is_refused_ahead_of_a_failing_tree_listing() {
    let fixture = Fixture::new();
    let destination = fixture.directory.path().join("registered");
    let status = Command::new("git")
        .args(["worktree", "add", "--quiet", "--detach"])
        .arg(&destination)
        .current_dir(fixture.repository())
        .status()
        .expect("register a worktree");
    assert!(status.success());
    fs::remove_dir_all(&destination).expect("delete the registered worktree");

    let receipt = failure_receipt(&fixture.add(&destination, false, "ls-tree"));
    let message = receipt["message"].as_str().expect("receipt message");
    assert!(
        message.contains("is already registered as a Git worktree"),
        "{receipt}"
    );
    assert_eq!(receipt["category"], "policy", "{receipt}");
}

#[test]
fn a_failing_config_read_is_reported_ahead_of_a_failing_tree_listing() {
    let fixture = Fixture::new();
    let receipt = failure_receipt(&fixture.add(
        &fixture.directory.path().join("view"),
        false,
        "config ls-tree",
    ));
    let message = receipt["message"].as_str().expect("receipt message");
    assert!(message.contains("injected config failure"), "{receipt}");
    assert!(!message.contains("injected ls-tree failure"), "{receipt}");
}

#[test]
fn a_failing_version_probe_is_reported_ahead_of_a_failing_tree_listing() {
    let fixture = Fixture::new();
    let receipt = failure_receipt(&fixture.add(
        &fixture.directory.path().join("view"),
        false,
        "version ls-tree",
    ));
    let message = receipt["message"].as_str().expect("receipt message");
    assert!(message.contains("injected version failure"), "{receipt}");
    assert!(!message.contains("injected ls-tree failure"), "{receipt}");
}
