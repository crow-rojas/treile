// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! Which units a caller may see and change (spec §4, §10).
//!
//! A unit is visible only if it matches `watch`, and controllable only if it matches both
//! `control` and `watch`. Matching is `fnmatch(3)` with no flags, the matcher systemd itself
//! applies to `ListUnitsByPatterns` patterns (`strv_fnmatch`), reimplemented here so a name can be
//! checked before anything reaches systemd or `journalctl`.

use std::fmt;

/// Which systemd manager a unit lives on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Manager {
    System,
    /// The user manager of `[machines.x.systemd].user`.
    User,
    /// A Windows scheduled task (`[machines.x.tasks]`): listed among the units so every view
    /// shows it, never matched by a systemd glob and never parsed from a unit path.
    Task,
}

/// The unit type suffixes systemd knows.
const UNIT_TYPES: [&str; 11] = [
    ".service",
    ".socket",
    ".device",
    ".mount",
    ".automount",
    ".swap",
    ".target",
    ".path",
    ".timer",
    ".slice",
    ".scope",
];

/// A concrete unit name as callers write it: `name.service` or `user:name.service`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct UnitRef {
    pub manager: Manager,
    /// The name without the `user:` prefix.
    pub name: String,
}

impl UnitRef {
    /// Parses a caller-supplied unit name. Only systemd's unit-name characters are accepted
    /// (`[A-Za-z0-9:_.\-@\\]`), so no glob, whitespace, slash or option-like text gets through.
    pub fn parse(s: &str) -> Option<UnitRef> {
        let (manager, name) = match s.strip_prefix("user:") {
            Some(rest) => (Manager::User, rest),
            None => (Manager::System, s),
        };
        let valid = name.len() <= 256
            && UNIT_TYPES
                .iter()
                .any(|t| name.len() > t.len() && name.ends_with(t))
            && !name.starts_with(['-', '.'])
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ":_.-@\\".contains(c));
        valid.then(|| UnitRef {
            manager,
            name: name.to_owned(),
        })
    }
}

impl fmt::Display for UnitRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.manager {
            Manager::System => f.write_str(&self.name),
            Manager::User => write!(f, "user:{}", self.name),
            Manager::Task => f.write_str(&self.name),
        }
    }
}

/// Splits configured globs by manager: (`system`, `user`) with the `user:` prefix removed.
pub fn split_patterns(globs: &[String]) -> (Vec<String>, Vec<String>) {
    let mut system = Vec::new();
    let mut user = Vec::new();
    for g in globs {
        match g.strip_prefix("user:") {
            Some(rest) => user.push(rest.to_owned()),
            None => system.push(g.clone()),
        }
    }
    (system, user)
}

/// True if `unit` matches any glob of its own manager.
pub fn matches_any(globs: &[String], unit: &UnitRef) -> bool {
    globs.iter().any(|g| {
        let (manager, pattern) = match g.strip_prefix("user:") {
            Some(rest) => (Manager::User, rest),
            None => (Manager::System, g.as_str()),
        };
        manager == unit.manager && fnmatch(pattern, &unit.name)
    })
}

/// The `watch`/`control` lists of one machine.
#[derive(Debug, Clone, Default)]
pub struct Allowlist {
    pub watch: Vec<String>,
    pub control: Vec<String>,
}

impl Allowlist {
    pub fn is_watched(&self, unit: &UnitRef) -> bool {
        matches_any(&self.watch, unit)
    }

    pub fn is_controlled(&self, unit: &UnitRef) -> bool {
        self.is_watched(unit) && matches_any(&self.control, unit)
    }
}

/// `fnmatch(pattern, s, 0)`: `*`, `?`, bracket expressions (`[a-z]`, `[!x]`, `[^x]`) and
/// backslash escapes. Without `FNM_PATHNAME`/`FNM_PERIOD`, `*` matches `/` and a leading `.`.
pub fn fnmatch(pattern: &str, s: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = s.chars().collect();
    // Iterative matcher with single-star backtracking (linear in practice, no recursion).
    let (mut pi, mut si) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while si < s.len() {
        if pi < p.len() {
            match p[pi] {
                '*' => {
                    star = Some((pi, si));
                    pi += 1;
                    continue;
                }
                '?' => {
                    pi += 1;
                    si += 1;
                    continue;
                }
                '[' => {
                    if let Some((matched, next)) = bracket(&p, pi, s[si]) {
                        if matched {
                            pi = next;
                            si += 1;
                            continue;
                        }
                    } else if s[si] == '[' {
                        // An unterminated bracket is a literal '['.
                        pi += 1;
                        si += 1;
                        continue;
                    }
                }
                '\\' if pi + 1 < p.len() => {
                    if p[pi + 1] == s[si] {
                        pi += 2;
                        si += 1;
                        continue;
                    }
                }
                c => {
                    if c == s[si] {
                        pi += 1;
                        si += 1;
                        continue;
                    }
                }
            }
        }
        match star {
            Some((sp, ss)) => {
                pi = sp + 1;
                si = ss + 1;
                star = Some((sp, ss + 1));
            }
            None => return false,
        }
    }
    p[pi..].iter().all(|&c| c == '*')
}

/// Matches `c` against the bracket expression starting at `p[start] == '['`.
/// Returns `(matched, index after ']')`, or `None` if the bracket is not terminated.
fn bracket(p: &[char], start: usize, c: char) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let negate = matches!(p.get(i), Some('!' | '^'));
    if negate {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        let ch = *p.get(i)?;
        if ch == ']' && !first {
            return Some((matched != negate, i + 1));
        }
        first = false;
        let lo = if ch == '\\' {
            i += 1;
            *p.get(i)?
        } else {
            ch
        };
        if p.get(i + 1) == Some(&'-') && p.get(i + 2).is_some_and(|&n| n != ']') {
            let hi = p[i + 2];
            if lo <= c && c <= hi {
                matched = true;
            }
            i += 3;
        } else {
            if lo == c {
                matched = true;
            }
            i += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnmatch_like_systemd() {
        let yes = [
            ("scraper-*.service", "scraper-site-a.service"),
            ("scraper-*.timer", "scraper-.timer"),
            ("ci-runner-run@*.service", "ci-runner-run@bd67ce19.service"),
            ("*", ""),
            ("*", "anything.at.all"),
            ("a?c.service", "abc.service"),
            ("[abc]x.service", "bx.service"),
            ("[!abc]x.service", "dx.service"),
            ("[^abc]x.service", "dx.service"),
            ("[a-c]x.service", "cx.service"),
            ("[]]x", "]x"),
            ("\\*x", "*x"),
            ("[x", "[x"),
            ("*.service", ".service"),
            ("a*b*c", "aXXbYYbZZc"),
        ];
        for (p, s) in yes {
            assert!(fnmatch(p, s), "{p} should match {s}");
        }
        let no = [
            ("scraper-*.service", "scraper-site-a.timer"),
            ("scraper-*.service", "xscraper-a.service"),
            ("orca-serve.service", "orca-serve.service.d"),
            ("a?c.service", "ac.service"),
            ("[!abc]x.service", "ax.service"),
            ("[a-c]x.service", "dx.service"),
            ("\\*x", "ax"),
            ("a*b*c", "aXXbYYbZZ"),
            ("", "a"),
        ];
        for (p, s) in no {
            assert!(!fnmatch(p, s), "{p} should not match {s}");
        }
    }

    #[test]
    fn unit_names_are_strict() {
        let u = UnitRef::parse("user:ci-runner.service").unwrap();
        assert_eq!(
            (u.manager, u.name.as_str()),
            (Manager::User, "ci-runner.service")
        );
        assert_eq!(u.to_string(), "user:ci-runner.service");
        assert!(UnitRef::parse("ci-runner-run@bd67ce19.service").is_some());
        assert!(UnitRef::parse("dev-disk-by\\x2duuid.device").is_some());
        for bad in [
            "",
            "user:",
            "noext",
            "scraper-*.service",
            "a b.service",
            "../etc/passwd",
            "a/b.service",
            "--since=x.service",
            "-x.service",
            ".hidden.service",
            "a\nb.service",
            "user:user:..",
            "x.conf",
            ".service",
        ] {
            assert!(UnitRef::parse(bad).is_none(), "{bad:?} should be refused");
        }
    }

    #[test]
    fn control_needs_watch_and_manager_must_match() {
        let list = Allowlist {
            watch: vec!["scraper-*.service".into(), "user:ci-runner.timer".into()],
            control: vec![
                "scraper-*.service".into(),
                "orca-serve.service".into(),
                "user:ci-runner.timer".into(),
            ],
        };
        let unit = |s| UnitRef::parse(s).unwrap();
        assert!(list.is_watched(&unit("scraper-merge.service")));
        assert!(list.is_controlled(&unit("scraper-merge.service")));
        // In control but not in watch: not controllable.
        assert!(!list.is_controlled(&unit("orca-serve.service")));
        // A user: glob does not match a system unit of the same name, and the other way round.
        assert!(list.is_watched(&unit("user:ci-runner.timer")));
        assert!(!list.is_watched(&unit("ci-runner.timer")));
        assert!(!list.is_watched(&unit("user:scraper-merge.service")));
    }
}
