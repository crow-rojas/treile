// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! `fleet.toml` tests: the worked example parses, every validation rule has a failing fixture in
//! `tests/fixtures/invalid/` (first line `# expect: <text in the single error>`), and machine
//! selection picks the right section.

use std::path::{Path, PathBuf};

use treile_core::config::{Error, Fleet, Os, Rect, SelectedBy};

fn example() -> Fleet {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/fleet.toml");
    Fleet::load(&path).unwrap_or_else(|e| panic!("examples/fleet.toml: {e}"))
}

#[test]
fn example_parses_with_defaults() {
    let fleet = example();
    assert_eq!(fleet.auth.port, 7307);
    assert_eq!(fleet.machines.len(), 3);

    let dev = &fleet.machines["crowpc-dev"];
    assert_eq!(dev.os, Os::Linux);
    let sd = dev.systemd.as_ref().unwrap();
    assert!(sd.watch.iter().any(|u| u == "user:ci-runner.service"));
    assert_eq!(dev.docker.as_ref().unwrap().socket, "/var/run/docker.sock");
    assert!(dev.always_on);
    assert_eq!(
        dev.checks.as_ref().unwrap().watch,
        ["scraper-*", "backup-*"]
    );
    let notify = fleet.notify.as_ref().unwrap();
    assert_eq!(
        (notify.machine.as_str(), notify.ntfy_url.as_str()),
        ("crowpc-dev", "https://ntfy.sh")
    );
    assert!(!fleet.machines["mac"].always_on);

    let pc = &fleet.machines["crowpc"];
    let rules = &pc.windows.as_ref().unwrap().rules;
    assert_eq!(rules.len(), 3);
    assert_eq!(rules[0].rect, Some(Rect::LeftHalf));

    let gm = fleet.game_mode.as_ref().unwrap();
    assert_eq!(
        (
            gm.detect_on.as_str(),
            gm.on_after_seconds,
            gm.off_after_seconds
        ),
        ("crowpc", 10, 60)
    );
}

#[test]
fn example_matches_the_spec() {
    // examples/fleet.toml is the spec's §4 example plus `hostname` on crowpc-dev.
    let spec =
        std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/spec.md"))
            .unwrap();
    let start = spec.find("```toml\nversion = 1").expect("spec §4 example") + "```toml\n".len();
    let end = start + spec[start..].find("```").unwrap();
    let from_spec = Fleet::parse(&spec[start..end]).unwrap_or_else(|e| panic!("spec §4: {e}"));
    assert_eq!(from_spec, example());
}

fn fixtures() -> Vec<PathBuf> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/invalid");
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == "toml"))
        .collect();
    files.sort();
    files
}

#[test]
fn every_invalid_fixture_fails_with_its_one_error() {
    let files = fixtures();
    assert!(files.len() >= 30, "fixtures went missing: {}", files.len());
    let mut failures = Vec::new();
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        let expect = text
            .lines()
            .next()
            .and_then(|l| l.strip_prefix("# expect: "))
            .unwrap_or_else(|| panic!("{}: first line must be `# expect: ...`", path.display()));
        let name = path.file_name().unwrap().to_string_lossy();
        match Fleet::parse(&text) {
            Ok(_) => failures.push(format!("{name}: parsed, expected {expect:?}")),
            Err(Error::Invalid(problems)) => {
                let all: Vec<String> = problems.iter().map(ToString::to_string).collect();
                if all.len() != 1 || !all[0].contains(expect) {
                    failures.push(format!(
                        "{name}: expected one problem containing {expect:?}, got {all:#?}"
                    ));
                }
            }
            Err(e) => {
                if !e.to_string().contains(expect) {
                    failures.push(format!("{name}: expected {expect:?}, got {e}"));
                }
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn hostname_selection_follows_the_running_os() {
    let fleet = example();
    // A WSL distro reports the Windows computer name.
    let s = fleet.select(None, "CrowPC", Os::Linux).unwrap();
    assert_eq!((s.name, s.by), ("crowpc-dev", SelectedBy::Hostname));
    let s = fleet.select(None, "CROWPC", Os::Windows).unwrap();
    assert_eq!(s.name, "crowpc");
    let s = fleet.select(None, "mac.local", Os::Macos).unwrap();
    assert_eq!(s.name, "mac");
    // A Mac whose host name is not "mac" needs --machine or `hostname`.
    let err = fleet
        .select(None, "Someones-MacBook-Pro.local", Os::Macos)
        .unwrap_err();
    assert!(err.contains("pass --machine"), "{err}");
}

#[test]
fn machine_flag_wins_on_any_os() {
    let fleet = example();
    let s = fleet.select(Some("crowpc"), "anything", Os::Linux).unwrap();
    assert_eq!((s.name, s.by), ("crowpc", SelectedBy::Flag));
    let err = fleet
        .select(Some("ghost"), "crowpc", Os::Linux)
        .unwrap_err();
    assert!(err.contains("no [machines.ghost]"), "{err}");
}
