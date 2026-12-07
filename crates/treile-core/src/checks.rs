// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! Health checks read from files (spec, Checks): any program writes one `<name>.json` per check
//! into `[checks].dir`, and the agent judges it on every read. The approach is Prometheus
//! node_exporter's textfile collector: the writer owns the file, the reader only reads it.
//!
//! This module is the pure half: which file names count, and what a report's bytes mean at a
//! given time. Opening the files safely is the agent's job.

use serde::Deserialize;

use crate::allowlist::fnmatch;
use crate::api::{CheckState, CheckStatus};

/// The only report `version` this build reads.
pub const VERSION: u32 = 1;
/// Larger files are refused unread.
pub const MAX_FILE_BYTES: u64 = 64 * 1024;
/// A longer summary is cut to this many characters.
pub const MAX_SUMMARY_CHARS: usize = 200;

/// The check name of a directory entry, when it is one to read: not hidden (writers write
/// `.<name>.json.tmp` and rename), ending in `.json`, and matching a `watch` glob.
pub fn check_name<'a>(file_name: &'a str, watch: &[String]) -> Option<&'a str> {
    if file_name.starts_with('.') {
        return None;
    }
    let name = file_name.strip_suffix(".json")?;
    (!name.is_empty() && watch.iter().any(|g| fnmatch(g, name))).then_some(name)
}

#[derive(Deserialize)]
struct Report {
    version: u32,
    name: String,
    status: Reported,
    summary: String,
    at: String,
    max_age_secs: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Reported {
    Ok,
    Warn,
    Fail,
}

/// A file that could not be used: a warning that says why, never what the file holds.
pub fn invalid(name: &str, error: impl Into<String>) -> CheckState {
    CheckState {
        name: name.to_owned(),
        status: CheckStatus::Warn,
        summary: "invalid report".into(),
        at: None,
        age_secs: None,
        error: Some(error.into()),
    }
}

/// Judges the report `bytes` of check `name` at `now_secs` (Unix seconds). A report older than
/// its `max_age_secs` fails, unless game mode is on here, which pauses timers on purpose.
pub fn evaluate(name: &str, bytes: &[u8], now_secs: i64, game_mode_on: bool) -> CheckState {
    let Ok(r) = serde_json::from_slice::<Report>(bytes) else {
        return invalid(name, "invalid JSON or missing fields");
    };
    if r.version != VERSION {
        return invalid(
            name,
            format!("unsupported version; this build reads {VERSION}"),
        );
    }
    if r.name != name {
        return invalid(name, "name mismatch: name must equal the file name");
    }
    let Ok(at) = r.at.parse::<jiff::Timestamp>() else {
        return invalid(name, "at is not an RFC 3339 time with an offset");
    };
    let age = u64::try_from(now_secs - at.as_second()).unwrap_or(0);
    let mut summary: String = r.summary.chars().take(MAX_SUMMARY_CHARS).collect();
    let status = if age > r.max_age_secs {
        if game_mode_on {
            CheckStatus::Paused
        } else {
            summary = format!("no report for {}", human_age(age));
            CheckStatus::Fail
        }
    } else {
        match r.status {
            Reported::Ok => CheckStatus::Ok,
            Reported::Warn => CheckStatus::Warn,
            Reported::Fail => CheckStatus::Fail,
        }
    };
    CheckState {
        name: name.to_owned(),
        status,
        summary,
        at: Some(r.at),
        age_secs: Some(age),
        error: None,
    }
}

/// `45s`, `12m`, `3h 20m`, `6d 4h`.
pub fn human_age(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs % 86_400 / 3600, secs % 3600 / 60);
    match (d, h, m) {
        (0, 0, 0) => format!("{secs}s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-02T20:00:00Z
    const NOW: i64 = 1_796_241_600;

    fn report(name: &str, status: &str, at: &str, max_age: u64) -> Vec<u8> {
        format!(
            r#"{{"version":1,"name":"{name}","status":"{status}","summary":"read 20 pages","at":"{at}","max_age_secs":{max_age}}}"#
        )
        .into_bytes()
    }

    #[test]
    fn picks_watched_json_files_only() {
        let watch = vec!["scraper-*".to_owned(), "backup-db".to_owned()];
        assert_eq!(check_name("scraper-a.json", &watch), Some("scraper-a"));
        assert_eq!(check_name("backup-db.json", &watch), Some("backup-db"));
        for f in [
            ".scraper-a.json.tmp",
            ".scraper-a.json",
            "scraper-a.json.tmp",
            "scraper-a.txt",
            "backup-other.json",
            ".json",
        ] {
            assert_eq!(check_name(f, &watch), None, "{f}");
        }
    }

    #[test]
    fn reports_its_status_while_fresh() {
        let s = evaluate(
            "scraper-a",
            &report("scraper-a", "warn", "2026-12-02T16:50:00-03:00", 3600),
            NOW,
            false,
        );
        assert_eq!(s.status, CheckStatus::Warn);
        assert_eq!(s.summary, "read 20 pages");
        assert_eq!(s.age_secs, Some(600));
        assert_eq!(s.at.as_deref(), Some("2026-12-02T16:50:00-03:00"));
        assert_eq!(s.error, None);
    }

    #[test]
    fn stale_fails_unless_game_mode_is_on() {
        let bytes = report("scraper-a", "ok", "2026-11-25T18:00:00Z", 3600);
        let s = evaluate("scraper-a", &bytes, NOW, false);
        assert_eq!(s.status, CheckStatus::Fail);
        assert_eq!(s.summary, "no report for 7d 2h");
        let s = evaluate("scraper-a", &bytes, NOW, true);
        assert_eq!(s.status, CheckStatus::Paused);
        assert_eq!(s.summary, "read 20 pages");
    }

    #[test]
    fn a_bad_file_warns_without_quoting_it() {
        let secret = "do-not-echo";
        let cases: [(&[u8], &str); 5] = [
            (secret.as_bytes(), "invalid JSON"),
            (
                &report("other", "ok", "2026-12-02T19:59:00Z", 60),
                "name mismatch",
            ),
            (
                &report("scraper-a", secret, "2026-12-02T19:59:00Z", 60),
                "invalid JSON",
            ),
            (
                &report("scraper-a", "ok", "2026-12-02 19:59:00", 60),
                "RFC 3339",
            ),
            (
                br#"{"version":2,"name":"scraper-a","status":"ok","summary":"","at":"2026-12-02T19:59:00Z","max_age_secs":60}"#,
                "unsupported version",
            ),
        ];
        for (bytes, why) in cases {
            let s = evaluate("scraper-a", bytes, NOW, false);
            assert_eq!(s.status, CheckStatus::Warn);
            let error = s.error.unwrap();
            assert!(error.contains(why), "{error}");
            assert!(!error.contains(secret) && !s.summary.contains(secret));
        }
    }

    #[test]
    fn long_summaries_are_cut() {
        let long = "é".repeat(500);
        let bytes = format!(
            r#"{{"version":1,"name":"a","status":"ok","summary":"{long}","at":"2026-12-02T20:00:00Z","max_age_secs":60}}"#
        );
        let s = evaluate("a", bytes.as_bytes(), NOW, false);
        assert_eq!(s.summary.chars().count(), MAX_SUMMARY_CHARS);
    }

    #[test]
    fn ages_read_like_people_write_them() {
        assert_eq!(human_age(45), "45s");
        assert_eq!(human_age(720), "12m");
        assert_eq!(human_age(12_000), "3h 20m");
        assert_eq!(human_age(7 * 86_400 + 7200), "7d 2h");
    }
}
