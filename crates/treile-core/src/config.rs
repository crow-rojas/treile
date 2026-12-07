// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! `fleet.toml`: one file, the same on every machine (spec §4, D8).
//!
//! [`Fleet::parse`] deserializes with `deny_unknown_fields`, fills defaults and then runs
//! [`validate`](Fleet::validate), returning every problem at once rather than the first.

mod validate;

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub use validate::Problem;

/// The only `version` this build understands.
pub const VERSION: u32 = 1;

/// Default local listener port (spec §10).
pub const DEFAULT_PORT: u16 = 7307;

/// The whole file.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Fleet {
    pub version: u32,
    pub auth: Auth,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_mode: Option<GameMode>,
    /// Phone notifications through ntfy, sent by one agent (spec §4, §10).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<Notify>,
    pub machines: BTreeMap<String, Machine>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Auth {
    /// `Tailscale-User-Login` values allowed through `tailscale serve`.
    #[serde(default)]
    pub allow: Vec<String>,
    /// Port of the loopback listener (MCP and the read-only API). Addresses are fixed in code.
    #[serde(default = "default_port")]
    pub port: u16,
}

/// Fleet-wide game mode settings (spec §9).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GameMode {
    /// The machine whose agent decides; it must be a Windows machine.
    pub detect_on: String,
    /// Executable names, or `*.exe:fullscreen` for any window covering its monitor.
    #[serde(default)]
    pub games: Vec<String>,
    #[serde(default = "default_on_after")]
    pub on_after_seconds: u64,
    #[serde(default = "default_off_after")]
    pub off_after_seconds: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Os {
    Linux,
    Windows,
    Macos,
}

impl Os {
    /// The OS this binary was built for.
    pub const fn current() -> Os {
        if cfg!(windows) {
            Os::Windows
        } else if cfg!(target_os = "macos") {
            Os::Macos
        } else {
            Os::Linux
        }
    }
}

impl fmt::Display for Os {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Os::Linux => "linux",
            Os::Windows => "windows",
            Os::Macos => "macos",
        })
    }
}

/// `[notify]`: the one agent that publishes the fleet's danger problems to an ntfy topic.
/// The topic and token live in files readable by that agent only, never in `fleet.toml`.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Notify {
    /// The machine whose agent sends.
    pub machine: String,
    #[serde(default = "default_ntfy_url")]
    pub ntfy_url: String,
    /// Absolute path of a file holding the topic.
    pub topic_file: String,
    /// Absolute path of a file holding an ntfy access token, sent as a Bearer token.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_file: Option<String>,
}

/// `[machines.<m>.checks]`: health checks read from files any program writes (spec, Checks).
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Checks {
    /// Absolute path of the directory holding one `<name>.json` per check.
    pub dir: String,
    /// Globs on the check name, matched like systemd watch globs.
    #[serde(default)]
    pub watch: Vec<String>,
}

/// One OS instance: crowpc (Windows) and crowpc-dev (its WSL distro) are two machines.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Machine {
    pub os: Os,
    /// Host name this section is picked by when `--machine` is not given; defaults to the
    /// section name. Compared case-insensitively on its first DNS label, and only against
    /// machines of the running OS, because a WSL distro inherits the Windows computer name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// The machine's `tailscale serve` URL, used by peers and the plugin.
    pub url: String,
    /// The machine should always answer: unreachable is a danger, not a warning (a laptop that
    /// sleeps must not page anyone).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_on: bool,
    /// This machine's loopback port, when it cannot use `[auth].port`: a Windows host and its
    /// WSL distro share `localhost` (WSL forwards the distro's ports to Windows), so one of the
    /// two agents needs another port. The Windows tailnet listener is this port + 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<String>,
    /// Windows Task Scheduler (Windows only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tasks: Option<Tasks>,
    /// systemd units (Linux only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub systemd: Option<Systemd>,
    /// Docker Engine API (Linux only in v1).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker: Option<Docker>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub game_mode: Option<MachineGameMode>,
    /// Window rules (Windows and Linux; macOS is a non-goal, spec §11).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub windows: Option<Windows>,
    /// Health checks read from files (spec, Checks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<Checks>,
}

impl Machine {
    /// The loopback port of this machine's agent: `port`, else `[auth].port`.
    pub fn port(&self, auth: &Auth) -> u16 {
        self.port.unwrap_or(auth.port)
    }

    /// The name this machine is picked by: `hostname`, else the section name.
    pub fn host_name<'a>(&'a self, section: &'a str) -> &'a str {
        self.hostname.as_deref().unwrap_or(section)
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Tasks {
    /// Exact task names.
    #[serde(default)]
    pub watch: Vec<String>,
    #[serde(default)]
    pub control: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Systemd {
    /// Whose user manager the `user:` units live on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// `ListUnitsByPatterns` globs; `user:` prefixes a unit of the user manager.
    #[serde(default)]
    pub watch: Vec<String>,
    /// A unit is controllable only if it matches both `control` and `watch`.
    #[serde(default)]
    pub control: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Docker {
    #[serde(default = "default_docker_socket")]
    pub socket: String,
}

#[derive(Debug, Clone, PartialEq, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MachineGameMode {
    /// Windows: scheduled tasks to end while a game runs.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pause_tasks: Vec<String>,
    /// The deciding machine: agents to tell to pause too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peers: Vec<String>,
    /// Linux: timers to stop.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pause_timers: Vec<String>,
    /// Linux: services to freeze (`FreezeUnit`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub freeze_units: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Windows {
    #[serde(default)]
    pub backend: Backend,
    /// The person's desktop (1-based): nothing is moved there unless a rule says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human_desktop: Option<u32>,
    #[serde(default)]
    pub rules: Vec<WindowRule>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    /// winvd on Windows; `XDG_CURRENT_DESKTOP` decides on Linux.
    #[default]
    Auto,
    Winvd,
    X11,
    Kwin,
}

impl Backend {
    fn fits(self, os: Os) -> bool {
        match self {
            Backend::Auto => true,
            Backend::Winvd => os == Os::Windows,
            Backend::X11 | Backend::Kwin => os == Os::Linux,
        }
    }
}

/// One window rule (spec §8). Matchers: `exe`, `title` (regex), `class`, `aumid` (regex,
/// Windows only); at least one.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WindowRule {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    /// Regex on the window's AppUserModelID (Windows). Chrome gives every window of a profile
    /// the same one, `Chrome.UserData.Profile8` for the `Profile 8` directory, so it tells
    /// profiles apart where titles cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aumid: Option<String>,
    /// 1-based virtual desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop: Option<u32>,
    /// 1-based monitor, in the OS's display order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<Rect>,
}

/// Where on its monitor a window goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "String", into = "String")]
pub enum Rect {
    Maximized,
    LeftHalf,
    RightHalf,
    /// `x,y,w,h` in pixels relative to the monitor's work area.
    Exact {
        x: i32,
        y: i32,
        w: u32,
        h: u32,
    },
}

impl TryFrom<String> for Rect {
    type Error = String;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        match s.as_str() {
            "maximized" => return Ok(Rect::Maximized),
            "left-half" => return Ok(Rect::LeftHalf),
            "right-half" => return Ok(Rect::RightHalf),
            _ => {}
        }
        let bad = || {
            format!(
                "rect {s:?}: expected \"maximized\", \"left-half\", \"right-half\" or \"x,y,w,h\""
            )
        };
        let parts: Vec<&str> = s.split(',').map(str::trim).collect();
        let [x, y, w, h] = parts.as_slice() else {
            return Err(bad());
        };
        let rect = Rect::Exact {
            x: x.parse().map_err(|_| bad())?,
            y: y.parse().map_err(|_| bad())?,
            w: w.parse().map_err(|_| bad())?,
            h: h.parse().map_err(|_| bad())?,
        };
        match rect {
            Rect::Exact { w: 0, .. } | Rect::Exact { h: 0, .. } => Err(bad()),
            r => Ok(r),
        }
    }
}

impl From<Rect> for String {
    fn from(r: Rect) -> String {
        match r {
            Rect::Maximized => "maximized".into(),
            Rect::LeftHalf => "left-half".into(),
            Rect::RightHalf => "right-half".into(),
            Rect::Exact { x, y, w, h } => format!("{x},{y},{w},{h}"),
        }
    }
}

fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_on_after() -> u64 {
    10
}
fn default_off_after() -> u64 {
    60
}
fn default_ntfy_url() -> String {
    "https://ntfy.sh".into()
}
fn default_docker_socket() -> String {
    "/var/run/docker.sock".into()
}

/// Why a `fleet.toml` could not be used.
#[derive(Debug)]
pub enum Error {
    Read(std::io::Error),
    /// TOML syntax, a wrong type or an unknown field.
    Parse(toml::de::Error),
    /// The file parsed but breaks one or more rules.
    Invalid(Vec<Problem>),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Read(e) => write!(f, "cannot read the file: {e}"),
            Error::Parse(e) => write!(f, "{e}"),
            Error::Invalid(problems) => {
                write!(f, "{} problem(s):", problems.len())?;
                for p in problems {
                    write!(f, "\n  - {p}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for Error {}

impl Fleet {
    /// Parses and validates a `fleet.toml` text.
    pub fn parse(text: &str) -> Result<Fleet, Error> {
        let fleet: Fleet = toml::from_str(text).map_err(Error::Parse)?;
        let problems = fleet.validate();
        if problems.is_empty() {
            Ok(fleet)
        } else {
            Err(Error::Invalid(problems))
        }
    }

    /// Reads, parses and validates a `fleet.toml` file.
    pub fn load(path: &Path) -> Result<Fleet, Error> {
        let text = std::fs::read_to_string(path).map_err(Error::Read)?;
        Fleet::parse(&text)
    }

    /// Every rule the file breaks; empty when it is valid.
    pub fn validate(&self) -> Vec<Problem> {
        validate::validate(self)
    }

    /// Picks this machine's section: by `--machine` when given (any OS, so a file can be
    /// checked anywhere), else the one machine of the running `os` whose host name matches.
    pub fn select<'a>(
        &'a self,
        machine: Option<&'a str>,
        hostname: &str,
        os: Os,
    ) -> Result<Selected<'a>, String> {
        if let Some(name) = machine {
            return match self.machines.get_key_value(name) {
                Some((name, m)) => Ok(Selected {
                    name,
                    machine: m,
                    by: SelectedBy::Flag,
                }),
                None => Err(format!(
                    "no [machines.{name}] in the file (machines: {})",
                    self.machine_names()
                )),
            };
        }
        self.machines
            .iter()
            .find(|(name, m)| m.os == os && same_host(m.host_name(name), hostname))
            .map(|(name, m)| Selected {
                name,
                machine: m,
                by: SelectedBy::Hostname,
            })
            .ok_or_else(|| {
                format!(
                    "no {os} machine has host name {hostname:?}; pass --machine or set \
                     `hostname` in its section (machines: {})",
                    self.machine_names()
                )
            })
    }

    fn machine_names(&self) -> String {
        self.machines
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// The section [`Fleet::select`] picked.
#[derive(Debug, Clone, Copy)]
pub struct Selected<'a> {
    pub name: &'a str,
    pub machine: &'a Machine,
    pub by: SelectedBy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectedBy {
    Flag,
    Hostname,
}

/// Host names compare case-insensitively on their first DNS label
/// (`CROWPC` = `crowpc`, `mac.local` = `mac`).
pub fn same_host(a: &str, b: &str) -> bool {
    let label = |s: &str| s.split('.').next().unwrap_or("").to_owned();
    let (a, b) = (label(a), label(b));
    !a.is_empty() && a.eq_ignore_ascii_case(&b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_round_trips() {
        for s in ["maximized", "left-half", "right-half", "-1920,0,960,1080"] {
            let r = Rect::try_from(s.to_owned()).unwrap();
            assert_eq!(String::from(r), s);
        }
        for s in ["", "full", "1,2,3", "1,2,0,4", "a,b,c,d"] {
            assert!(Rect::try_from(s.to_owned()).is_err(), "{s}");
        }
    }

    #[test]
    fn host_names_compare_on_first_label() {
        assert!(same_host("CrowPC", "crowpc"));
        assert!(same_host("mac", "mac.local"));
        assert!(!same_host("crowpc", "crowpc-dev"));
        assert!(!same_host("", ""));
    }
}
