//! The copy-on-write guard shared by CLI tests that need a native backend.
//!
//! Kept out of `support/mod.rs` because the crate's unit tests also compile
//! that module, and Cargo sets `CARGO_BIN_EXE_riftri` only for integration
//! tests.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;

/// The backend doctor selects for `destination`, or None so the caller can
/// skip on volumes without one. Any `RIFTRI_REQUIRE_*=1` (REFLINK, OVERLAYFS,
/// REFS, ...) means CI promised a backend, so a missing one fails instead.
pub(crate) fn selected_backend(repository: &Path, destination: &Path) -> Option<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_riftri"))
        .args(["doctor", "--destination"])
        .arg(destination)
        .arg("--json")
        .current_dir(repository)
        .output()
        .expect("run riftri doctor");
    assert!(
        output.status.success(),
        "riftri doctor failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let doctor: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("parse doctor JSON");
    if let Some(backend) = doctor["destination_readiness"]["backend"].as_str() {
        return Some(backend.to_owned());
    }
    if let Some(required) = backend_requirement(std::env::vars_os()) {
        panic!("{required}=1 but doctor selected no backend: {doctor}");
    }
    eprintln!("skipping: no copy-on-write backend for this volume");
    None
}

/// The first `RIFTRI_REQUIRE_*` variable set to exactly `1`, the rule
/// `hegel_cli/common.rs` and `setup_cli.rs` already use.
fn backend_requirement(
    variables: impl IntoIterator<Item = (OsString, OsString)>,
) -> Option<String> {
    variables.into_iter().find_map(|(key, value)| {
        let key = key.to_string_lossy();
        (key.starts_with("RIFTRI_REQUIRE_") && value == "1").then(|| key.into_owned())
    })
}

#[test]
fn every_riftri_require_flag_makes_a_missing_backend_fatal() {
    let set = |key: &str, value: &str| vec![(OsString::from(key), OsString::from(value))];
    for key in [
        "RIFTRI_REQUIRE_REFLINK",
        "RIFTRI_REQUIRE_OVERLAYFS",
        "RIFTRI_REQUIRE_REFS",
    ] {
        assert_eq!(backend_requirement(set(key, "1")), Some(key.to_owned()));
        assert_eq!(backend_requirement(set(key, "0")), None);
        assert_eq!(backend_requirement(set(key, "")), None);
    }
    assert_eq!(backend_requirement(set("REQUIRE_REFS", "1")), None);
    assert_eq!(backend_requirement(Vec::new()), None);
}
