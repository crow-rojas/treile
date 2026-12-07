// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! Journal lines through `journalctl -o json`, spawned with a fixed argv and no shell
//! (Cockpit's approach, spec §14). The unit name has already passed [`UnitRef::parse`] and the
//! `watch` allowlist; it only ever appears inside a single `--unit=` or `FIELD=` argument.

use std::time::Duration;

use serde_json::Value;
use treile_core::allowlist::{Manager, UnitRef};
use treile_core::api::LogLine;

/// Hard cap on lines per request (spec §5).
pub const MAX_LINES: u32 = 2000;

const TIMEOUT: Duration = Duration::from_secs(10);

/// The argv (program first) that reads the last `lines` entries of `unit`.
///
/// System units: `--unit=`, which also matches systemd's own messages about the unit.
/// `user:` units: as root, `--user-unit` matches root's UID and finds nothing (spec §6), so the
/// match is built by hand the way `journalctl --user-unit` does for its own user: the unit's
/// processes (`_SYSTEMD_USER_UNIT`) or the user manager's messages about it (`USER_UNIT`),
/// each with `_UID` of the unit's owner.
pub fn argv(unit: &UnitRef, lines: u32, user_uid: Option<u32>) -> Option<Vec<String>> {
    let mut argv: Vec<String> = ["journalctl", "--no-pager", "--quiet", "--output=json"]
        .map(String::from)
        .to_vec();
    argv.push(format!("--lines={}", lines.clamp(1, MAX_LINES)));
    match unit.manager {
        Manager::System => argv.push(format!("--unit={}", unit.name)),
        Manager::User => {
            let uid = user_uid?;
            argv.extend([
                format!("_SYSTEMD_USER_UNIT={}", unit.name),
                format!("_UID={uid}"),
                "+".to_owned(),
                format!("USER_UNIT={}", unit.name),
                format!("_UID={uid}"),
            ]);
        }
        Manager::Task => return None,
    }
    Some(argv)
}

/// Parses one line of `journalctl -o json`. Entries without a timestamp or cursor are skipped.
pub fn parse_line(line: &str) -> Option<LogLine> {
    let v: Value = serde_json::from_str(line).ok()?;
    let field = |k: &str| v.get(k).and_then(Value::as_str);
    Some(LogLine {
        time_usec: field("__REALTIME_TIMESTAMP")?.parse().ok()?,
        cursor: field("__CURSOR")?.to_owned(),
        priority: field("PRIORITY").and_then(|p| p.parse().ok()),
        identifier: field("SYSLOG_IDENTIFIER").map(str::to_owned),
        pid: field("_PID").and_then(|p| p.parse().ok()),
        message: message(v.get("MESSAGE")),
    })
}

/// `MESSAGE` is a string, an array of bytes when it is not valid UTF-8 (shown lossily), or
/// absent/null.
fn message(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(bytes)) => {
            let bytes: Vec<u8> = bytes
                .iter()
                .filter_map(|b| b.as_u64().and_then(|b| u8::try_from(b).ok()))
                .collect();
            String::from_utf8_lossy(&bytes).into_owned()
        }
        _ => String::new(),
    }
}

/// Parses `journalctl -o json` output, one entry per line.
pub fn parse_output(stdout: &str) -> Vec<LogLine> {
    stdout.lines().filter_map(parse_line).collect()
}

/// Runs `argv` and parses its output.
pub async fn read(argv: &[String]) -> Result<Vec<LogLine>, String> {
    let (program, args) = argv.split_first().ok_or("empty argv")?;
    let child = tokio::process::Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(TIMEOUT, child)
        .await
        .map_err(|_| "journalctl timed out".to_owned())?
        .map_err(|e| format!("cannot run journalctl: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "journalctl failed ({}): {}",
            out.status,
            err.trim()
        ));
    }
    Ok(parse_output(&String::from_utf8_lossy(&out.stdout)))
}

/// Beszel's permission probe: can this process read the system journal at all?
pub async fn probe() -> Result<(), String> {
    let argv: Vec<String> = [
        "journalctl",
        "--no-pager",
        "--quiet",
        "--system",
        "--lines=1",
        "--output=json",
    ]
    .map(String::from)
    .to_vec();
    read(&argv).await.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit(s: &str) -> UnitRef {
        UnitRef::parse(s).unwrap()
    }

    #[test]
    fn system_argv() {
        assert_eq!(
            argv(&unit("scraper-site-a.service"), 200, None).unwrap(),
            [
                "journalctl",
                "--no-pager",
                "--quiet",
                "--output=json",
                "--lines=200",
                "--unit=scraper-site-a.service"
            ]
        );
    }

    #[test]
    fn user_argv_matches_by_uid() {
        assert_eq!(
            argv(&unit("user:ci-runner.service"), 50, Some(1000)).unwrap(),
            [
                "journalctl",
                "--no-pager",
                "--quiet",
                "--output=json",
                "--lines=50",
                "_SYSTEMD_USER_UNIT=ci-runner.service",
                "_UID=1000",
                "+",
                "USER_UNIT=ci-runner.service",
                "_UID=1000",
            ]
        );
        assert_eq!(argv(&unit("user:ci-runner.service"), 50, None), None);
    }

    #[test]
    fn lines_are_clamped() {
        let a = argv(&unit("x.service"), 1_000_000, None).unwrap();
        assert!(a.contains(&"--lines=2000".to_owned()));
        let a = argv(&unit("x.service"), 0, None).unwrap();
        assert!(a.contains(&"--lines=1".to_owned()));
    }

    #[test]
    fn parses_captured_output() {
        let lines = parse_output(include_str!("../tests/fixtures/journal.jsonl"));
        assert_eq!(lines.len(), 4, "the entry without a cursor is skipped");
        assert_eq!(lines[0].time_usec, 1764712800123456);
        assert_eq!(lines[0].priority, Some(6));
        assert_eq!(lines[0].identifier.as_deref(), Some("systemd"));
        assert_eq!(
            lines[0].message,
            "Starting scraper-site-a.service - Scrape Site A..."
        );
        assert_eq!(lines[1].pid, Some(4242));
        assert_eq!(
            lines[2].message, "caf\u{e9} \u{fffd}",
            "byte-array MESSAGE is decoded lossily"
        );
        assert_eq!(lines[3].message, "", "null MESSAGE");
        assert!(lines.iter().all(|l| l.cursor.starts_with("s=")));
    }
}
