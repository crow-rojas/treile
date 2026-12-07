// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! The rules serde cannot express. Each problem names the TOML path it is about.

use std::collections::BTreeMap;
use std::fmt;

use super::{Fleet, Machine, Os, VERSION, WindowRule};

/// One broken rule, with the TOML path it is about.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: String,
    pub message: String,
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.path, self.message)
    }
}

#[derive(Default)]
struct Problems(Vec<Problem>);

impl Problems {
    fn push(&mut self, path: impl Into<String>, message: impl Into<String>) {
        self.0.push(Problem {
            path: path.into(),
            message: message.into(),
        });
    }
}

pub(super) fn validate(fleet: &Fleet) -> Vec<Problem> {
    let mut p = Problems::default();

    if fleet.version != VERSION {
        p.push(
            "version",
            format!(
                "unsupported version {}; this build reads {VERSION}",
                fleet.version
            ),
        );
    }
    if fleet.auth.port == 0 {
        p.push("auth.port", "must be 1-65535");
    }
    if fleet.auth.allow.iter().all(|l| l.trim().is_empty()) {
        p.push(
            "auth.allow",
            "empty, so every request over the tailnet gets 403; list the owner's Tailscale login",
        );
    }
    if fleet.machines.is_empty() {
        p.push("machines", "no machines");
    }

    if let Some(gm) = &fleet.game_mode {
        match fleet.machines.get(&gm.detect_on) {
            None => p.push("game_mode.detect_on", unknown_machine(&gm.detect_on, fleet)),
            Some(m) if m.os != Os::Windows => p.push(
                "game_mode.detect_on",
                format!(
                    "{:?} is os {}; game detection runs on windows only",
                    gm.detect_on, m.os
                ),
            ),
            Some(_) => {}
        }
        for (i, game) in gm.games.iter().enumerate() {
            if game != "*.exe:fullscreen" && !game.to_ascii_lowercase().ends_with(".exe") {
                p.push(
                    format!("game_mode.games[{i}]"),
                    format!("{game:?}: expected an executable name ending in .exe, or \"*.exe:fullscreen\""),
                );
            }
        }
        if gm.on_after_seconds == 0 || gm.off_after_seconds == 0 {
            p.push(
                "game_mode",
                "on_after_seconds and off_after_seconds must be at least 1",
            );
        }
    }

    if let Some(n) = &fleet.notify {
        let os = fleet.machines.get(&n.machine).map(|m| m.os);
        match os {
            None => p.push("notify.machine", unknown_machine(&n.machine, fleet)),
            Some(os) => {
                for (field, path) in [
                    ("topic_file", Some(&n.topic_file)),
                    ("token_file", n.token_file.as_ref()),
                ] {
                    if let Some(path) = path
                        && !is_absolute(path, os)
                    {
                        p.push(
                            format!("notify.{field}"),
                            format!("{path:?} is not an absolute path on {os}"),
                        );
                    }
                }
            }
        }
        if !(n.ntfy_url.starts_with("https://") || n.ntfy_url.starts_with("http://")) {
            p.push(
                "notify.ntfy_url",
                format!("{:?}: expected an http(s) URL", n.ntfy_url),
            );
        }
    }

    for (name, m) in &fleet.machines {
        machine(&mut p, fleet, name, m);
    }

    // Two sections that the same host would pick (spec §4: a WSL distro shares the Windows name,
    // so only machines of one OS can clash).
    let mut seen: BTreeMap<(Os, String), &str> = BTreeMap::new();
    for (name, m) in &fleet.machines {
        let host = m.host_name(name);
        let label = host.split('.').next().unwrap_or("").to_ascii_lowercase();
        if let Some(other) = seen.insert((m.os, label), name) {
            p.push(
                format!("machines.{name}"),
                format!("same host name {host:?} and os {} as [machines.{other}]; set `hostname` on one", m.os),
            );
        }
    }

    p.0
}

fn machine(p: &mut Problems, fleet: &Fleet, name: &str, m: &Machine) {
    let at = |field: &str| format!("machines.{name}.{field}");
    let wrong_os = |section: &str, fits: &str| {
        format!(
            "[{section}] is for {fits} machines; this one is os {}",
            m.os
        )
    };

    if let Some(h) = &m.hostname
        && (h.is_empty() || h.chars().any(|c| c.is_whitespace()))
    {
        p.push(at("hostname"), format!("{h:?} is not a host name"));
    }
    if m.port == Some(0) {
        p.push(at("port"), "must be 1-65535");
    }
    if !(m.url.starts_with("https://") || m.url.starts_with("http://")) {
        p.push(at("url"), format!("{:?}: expected an http(s) URL", m.url));
    }
    peers(p, fleet, name, &at("peers"), &m.peers);

    if let Some(tasks) = &m.tasks {
        if m.os != Os::Windows {
            p.push(at("tasks"), wrong_os("tasks", "windows"));
        }
        names(p, &at("tasks.watch"), &tasks.watch);
        names(p, &at("tasks.control"), &tasks.control);
    }

    let user_set = m.systemd.as_ref().is_some_and(|s| s.user.is_some());
    if let Some(sd) = &m.systemd {
        if m.os != Os::Linux {
            p.push(at("systemd"), wrong_os("systemd", "linux"));
        }
        if let Some(u) = &sd.user
            && !is_user_name(u)
        {
            p.push(at("systemd.user"), format!("{u:?} is not a user name"));
        }
        units(p, &at("systemd.watch"), &sd.watch, user_set);
        units(p, &at("systemd.control"), &sd.control, user_set);
    }

    if let Some(c) = &m.checks {
        if !is_absolute(&c.dir, m.os) {
            p.push(
                at("checks.dir"),
                format!("{:?} is not an absolute path on {}", c.dir, m.os),
            );
        }
        if c.watch.is_empty() {
            p.push(at("checks.watch"), "empty, so no check is read");
        }
        for (i, g) in c.watch.iter().enumerate() {
            if g.trim().is_empty() || g.chars().any(|c| c.is_control() || "/\\".contains(c)) {
                p.push(
                    format!("{}[{i}]", at("checks.watch")),
                    format!("{g:?} is not a check name or glob"),
                );
            }
        }
    }

    if m.docker.is_some() && m.os != Os::Linux {
        p.push(at("docker"), wrong_os("docker", "linux"));
    }

    if let Some(gm) = &m.game_mode {
        if !gm.pause_tasks.is_empty() && m.os != Os::Windows {
            p.push(
                at("game_mode.pause_tasks"),
                format!(
                    "scheduled tasks exist on windows only; this machine is os {}",
                    m.os
                ),
            );
        }
        names(p, &at("game_mode.pause_tasks"), &gm.pause_tasks);
        for (field, list) in [
            ("pause_timers", &gm.pause_timers),
            ("freeze_units", &gm.freeze_units),
        ] {
            if !list.is_empty() && m.os != Os::Linux {
                p.push(
                    at(&format!("game_mode.{field}")),
                    format!(
                        "systemd units exist on linux only; this machine is os {}",
                        m.os
                    ),
                );
            }
            units(p, &at(&format!("game_mode.{field}")), list, user_set);
        }
        for (i, t) in gm.pause_timers.iter().enumerate() {
            if !t.ends_with(".timer") {
                p.push(
                    format!("{}[{i}]", at("game_mode.pause_timers")),
                    format!("{t:?} is not a .timer"),
                );
            }
        }
        for (i, u) in gm.freeze_units.iter().enumerate() {
            if u.ends_with(".timer") {
                p.push(
                    format!("{}[{i}]", at("game_mode.freeze_units")),
                    format!("{u:?}: timers are paused with pause_timers, not frozen"),
                );
            }
        }
        if !gm.peers.is_empty() && fleet.game_mode.as_ref().is_none_or(|g| g.detect_on != name) {
            p.push(
                at("game_mode.peers"),
                "only the game_mode.detect_on machine tells peers to pause",
            );
        }
        peers(p, fleet, name, &at("game_mode.peers"), &gm.peers);
    }

    if let Some(w) = &m.windows {
        if m.os == Os::Macos {
            p.push(
                at("windows"),
                "window placement is not supported on macos (spec §11)",
            );
        }
        if !w.backend.fits(m.os) {
            p.push(
                at("windows.backend"),
                format!("backend {:?} does not run on {}", w.backend, m.os),
            );
        }
        if w.human_desktop == Some(0) {
            p.push(at("windows.human_desktop"), "desktops are numbered from 1");
        }
        let mut rule_names = BTreeMap::new();
        for (i, rule) in w.rules.iter().enumerate() {
            window_rule(p, &format!("{}[{i}]", at("windows.rules")), rule, m.os);
            if let Some(first) = rule_names.insert(rule.name.as_str(), i) {
                p.push(
                    format!("{}[{i}]", at("windows.rules")),
                    format!("rule name {:?} already used by rules[{first}]", rule.name),
                );
            }
        }
    }
}

fn window_rule(p: &mut Problems, at: &str, rule: &WindowRule, os: Os) {
    if rule.name.trim().is_empty() {
        p.push(at, "a rule needs a name");
    }
    if rule.exe.is_none() && rule.title.is_none() && rule.class.is_none() && rule.aumid.is_none() {
        p.push(
            at,
            format!(
                "rule {:?} has no matcher; set exe, title, class or aumid",
                rule.name
            ),
        );
    }
    for (field, v) in [("exe", &rule.exe), ("class", &rule.class)] {
        if v.as_deref().is_some_and(|s| s.trim().is_empty()) {
            p.push(format!("{at}.{field}"), "empty");
        }
    }
    for (field, re) in [("title", &rule.title), ("aumid", &rule.aumid)] {
        if let Some(re) = re
            && let Err(e) = regex::Regex::new(re)
        {
            p.push(format!("{at}.{field}"), format!("invalid regex: {e}"));
        }
    }
    if rule.aumid.is_some() && os != Os::Windows {
        p.push(
            format!("{at}.aumid"),
            format!("AppUserModelIDs are a Windows thing; {os} windows have none"),
        );
    }
    if rule.desktop.is_none() && rule.monitor.is_none() && rule.rect.is_none() {
        p.push(
            at,
            format!(
                "rule {:?} does nothing; set desktop, monitor or rect",
                rule.name
            ),
        );
    }
    if rule.desktop == Some(0) || rule.monitor == Some(0) {
        p.push(at, "desktops and monitors are numbered from 1");
    }
}

fn peers(p: &mut Problems, fleet: &Fleet, me: &str, at: &str, list: &[String]) {
    for (i, peer) in list.iter().enumerate() {
        if peer == me {
            p.push(format!("{at}[{i}]"), "a machine is not its own peer");
        } else if !fleet.machines.contains_key(peer) {
            p.push(format!("{at}[{i}]"), unknown_machine(peer, fleet));
        }
    }
}

/// Task names: exact, non-empty.
fn names(p: &mut Problems, at: &str, list: &[String]) {
    for (i, n) in list.iter().enumerate() {
        if n.trim().is_empty() || n.chars().any(char::is_control) {
            p.push(format!("{at}[{i}]"), format!("{n:?} is not a name"));
        }
    }
}

/// systemd unit globs, optionally `user:`-prefixed.
fn units(p: &mut Problems, at: &str, list: &[String], user_set: bool) {
    for (i, u) in list.iter().enumerate() {
        let (is_user, glob) = match u.strip_prefix("user:") {
            Some(rest) => (true, rest),
            None => (false, u.as_str()),
        };
        if is_user && !user_set {
            p.push(
                format!("{at}[{i}]"),
                format!("{u:?} is a user: unit but [systemd].user is not set"),
            );
        }
        // systemd unit names: ASCII letters, digits, ":-_.\@", plus glob characters.
        let ok_char = |c: char| c.is_ascii_alphanumeric() || ":-_.\\@*?[]!".contains(c);
        if glob.is_empty() || !glob.chars().all(ok_char) {
            p.push(
                format!("{at}[{i}]"),
                format!("{u:?} is not a unit name or glob"),
            );
        }
    }
}

/// Absolute on the machine's OS, wherever the file is checked: `/...`, or `C:\...` and
/// `\\server\share` on Windows.
fn is_absolute(path: &str, os: Os) -> bool {
    match os {
        Os::Windows => {
            let b = path.as_bytes();
            path.starts_with("\\\\")
                || (b.len() > 2
                    && b[0].is_ascii_alphabetic()
                    && b[1] == b':'
                    && (b[2] == b'\\' || b[2] == b'/'))
        }
        Os::Linux | Os::Macos => path.starts_with('/'),
    }
}

fn is_user_name(u: &str) -> bool {
    !u.is_empty()
        && !u.starts_with('-')
        && u.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

fn unknown_machine(name: &str, fleet: &Fleet) -> String {
    format!(
        "unknown machine {name:?} (machines: {})",
        fleet
            .machines
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    )
}
