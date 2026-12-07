// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! `treile check` end to end: exit codes and what it prints.

use std::path::Path;
use std::process::Command;

fn check(args: &[&str]) -> (bool, String, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_treile"))
        .arg("check")
        .args(args)
        .env_remove("TREILE_CONFIG")
        .output()
        .unwrap();
    let text = |b: Vec<u8>| String::from_utf8(b).unwrap();
    (out.status.success(), text(out.stdout), text(out.stderr))
}

fn example() -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/fleet.toml")
        .display()
        .to_string()
}

#[test]
fn prints_only_the_selected_section() {
    let (ok, stdout, stderr) = check(&["--config", &example(), "--machine", "crowpc-dev"]);
    assert!(ok, "{stderr}");
    assert!(stdout.contains("[machines.crowpc-dev]"), "{stdout}");
    assert!(stdout.contains("# picked by --machine"), "{stdout}");
    assert!(!stdout.contains("[machines.crowpc]"), "{stdout}");
    // Logins in [auth].allow are not echoed.
    assert!(!stdout.contains("owner@example.com"), "{stdout}");
    // The sending machine shows [notify] (paths only) and its checks.
    assert!(stdout.contains("[notify]"), "{stdout}");
    assert!(stdout.contains("[machines.crowpc-dev.checks]"), "{stdout}");
    let (_, mac, _) = check(&["--config", &example(), "--machine", "mac"]);
    assert!(!mac.contains("[notify]"), "{mac}");
}

#[test]
fn fails_on_an_invalid_file() {
    let bad = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../treile-core/tests/fixtures/invalid/unknown_peer.toml");
    let (ok, _, stderr) = check(&["--config", &bad.display().to_string(), "--machine", "a"]);
    assert!(!ok);
    assert!(stderr.contains("unknown machine \"ghost\""), "{stderr}");
}

#[test]
fn fails_on_an_unknown_machine_and_a_missing_file() {
    let (ok, _, stderr) = check(&["--config", &example(), "--machine", "ghost"]);
    assert!(!ok);
    assert!(stderr.contains("no [machines.ghost]"), "{stderr}");
    let (ok, _, stderr) = check(&["--config", "does-not-exist.toml"]);
    assert!(!ok);
    assert!(stderr.contains("cannot read"), "{stderr}");
}
