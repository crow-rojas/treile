// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! The window rule engine (spec §8), shared by every OS backend: which rule a window matches,
//! and what to do about it. Pure: backends list windows and carry out the plan.
//!
//! Focus is the hard constraint (spec D5): the plan never touches the active window, and
//! backends never activate a window or switch the current desktop.

use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::config::{Rect, WindowRule};

/// A top-level window as a backend sees it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    /// Backend-specific handle (X11 window id, KWin internal id, HWND).
    pub id: String,
    pub title: String,
    /// Process image name (`chrome`, `chrome.exe`), when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exe: Option<String>,
    /// X11 `WM_CLASS` instance and class, Wayland app id, or Win32 class.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub classes: Vec<String>,
    /// Windows AppUserModelID (`Chrome.UserData.Profile8`), when the window has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub aumid: Option<String>,
    /// 1-based desktop; `None` when on all desktops or unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop: Option<u32>,
    /// Frame geometry in root coordinates, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub geometry: Option<Area>,
    /// Holds the input focus; never moved.
    pub active: bool,
    pub minimized: bool,
}

/// A rectangle in screen pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl Area {
    /// Where `rect` puts a window inside this area (a monitor's work area).
    pub fn place(self, rect: Rect) -> Area {
        match rect {
            Rect::Maximized => self,
            Rect::LeftHalf => Area {
                w: self.w / 2,
                ..self
            },
            Rect::RightHalf => Area {
                x: self.x + (self.w / 2) as i32,
                w: self.w - self.w / 2,
                ..self
            },
            Rect::Exact { x, y, w, h } => Area {
                x: self.x + x,
                y: self.y + y,
                w,
                h,
            },
        }
    }

    /// The overlap of two areas, if any.
    pub fn intersect(self, other: Area) -> Option<Area> {
        let x0 = self.x.max(other.x);
        let y0 = self.y.max(other.y);
        let x1 = (self.x + self.w as i32).min(other.x + other.w as i32);
        let y1 = (self.y + self.h as i32).min(other.y + other.h as i32);
        (x1 > x0 && y1 > y0).then(|| Area {
            x: x0,
            y: y0,
            w: (x1 - x0) as u32,
            h: (y1 - y0) as u32,
        })
    }
}

/// One display as the OS numbers it (`treile displays`): what `monitor = N` in a rule means.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DisplayInfo {
    /// What `monitor = N` refers to: Windows' display number (Settings > Display), or on X11
    /// the position left to right, then top to bottom.
    pub number: u32,
    /// `\\.\DISPLAY2` on Windows, the RandR monitor name (`DP-1`) on X11.
    pub name: String,
    pub primary: bool,
    pub bounds: Area,
    /// Without the taskbar or panels: where `rect` places windows.
    pub work: Area,
    /// Scale factor (1.5 = 150 %), when the OS has one per display (Windows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<f32>,
}

/// Rules with their title and AppUserModelID regexes compiled once.
#[derive(Debug, Clone)]
pub struct Rules {
    rules: Vec<Compiled>,
}

#[derive(Debug, Clone)]
struct Compiled {
    rule: WindowRule,
    title: Option<Regex>,
    aumid: Option<Regex>,
}

impl Rules {
    /// Compiles the rules. `fleet.toml` validation already rejected bad regexes.
    pub fn new(rules: &[WindowRule]) -> Result<Rules, String> {
        let rules = rules
            .iter()
            .map(|r| {
                let compile = |re: &Option<String>| {
                    re.as_deref()
                        .map(Regex::new)
                        .transpose()
                        .map_err(|e| format!("rule {:?}: {e}", r.name))
                };
                Ok(Compiled {
                    rule: r.clone(),
                    title: compile(&r.title)?,
                    aumid: compile(&r.aumid)?,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(Rules { rules })
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// The first rule whose every matcher matches (spec §8: first rule wins). `exe` and `class`
    /// compare case-insensitively; `exe` ignores a `.exe` suffix on either side, so `chrome.exe`
    /// in a shared rule also matches Linux's `chrome`. A window without an AppUserModelID never
    /// matches an `aumid` rule.
    pub fn find(&self, w: &WindowInfo) -> Option<&WindowRule> {
        self.rules
            .iter()
            .find(|Compiled { rule, title, aumid }| {
                let exe_ok = rule.exe.as_deref().is_none_or(|want| {
                    w.exe
                        .as_deref()
                        .is_some_and(|have| strip_exe(have).eq_ignore_ascii_case(strip_exe(want)))
                });
                let class_ok = rule
                    .class
                    .as_deref()
                    .is_none_or(|want| w.classes.iter().any(|c| c.eq_ignore_ascii_case(want)));
                let title_ok = title.as_ref().is_none_or(|re| re.is_match(&w.title));
                let aumid_ok = aumid
                    .as_ref()
                    .is_none_or(|re| w.aumid.as_deref().is_some_and(|a| re.is_match(a)));
                exe_ok && class_ok && title_ok && aumid_ok
            })
            .map(|c| &c.rule)
    }
}

fn strip_exe(s: &str) -> &str {
    let n = s.len();
    if n > 4 && s[n - 4..].eq_ignore_ascii_case(".exe") {
        &s[..n - 4]
    } else {
        s
    }
}

/// What to do with one window.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Action {
    pub window: String,
    pub rule: String,
    /// Move to this 1-based desktop (only when it is somewhere else).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop: Option<u32>,
    /// Place on this 1-based monitor with this rect (the backend skips it when already there).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<(u32, Rect)>,
}

/// Why a matching window was left alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Skip {
    /// It has the input focus; moving it could pull the person along (spec §15 risk 2).
    Active,
}

/// The plan for every window: an action, or why a matching window is skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Plan {
    pub actions: Vec<Action>,
    pub skipped: Vec<(String, Skip)>,
}

/// Plans the rules for `windows`. Windows no rule matches are not mentioned.
///
/// A rule with `rect` but no `monitor` places on monitor 1. Minimized windows change desktop
/// but are not placed (spec §8: moved between desktops but not restored).
pub fn plan(rules: &Rules, windows: &[WindowInfo]) -> Plan {
    let mut out = Plan::default();
    for w in windows {
        let Some(rule) = rules.find(w) else { continue };
        if w.active {
            out.skipped.push((w.id.clone(), Skip::Active));
            continue;
        }
        let desktop = rule.desktop.filter(|d| w.desktop != Some(*d));
        let place = (!w.minimized && (rule.monitor.is_some() || rule.rect.is_some())).then(|| {
            (
                rule.monitor.unwrap_or(1),
                rule.rect.unwrap_or(Rect::Maximized),
            )
        });
        if desktop.is_some() || place.is_some() {
            out.actions.push(Action {
                window: w.id.clone(),
                rule: rule.name.clone(),
                desktop,
                place,
            });
        }
    }
    out
}

/// The display a rule's `monitor = N` lands on when only `count` are connected: N itself, or
/// the next lower one that exists, so unplugging a display moves its windows instead of
/// leaving them where they are. `None` when no display is connected.
pub fn monitor_or_fallback(wanted: u32, count: usize) -> Option<u32> {
    let count = u32::try_from(count).unwrap_or(u32::MAX);
    (count > 0).then(|| wanted.clamp(1, count))
}

#[cfg(test)]
mod tests {

    #[test]
    fn a_missing_monitor_falls_back_to_the_next_lower_one() {
        assert_eq!(monitor_or_fallback(2, 2), Some(2));
        assert_eq!(monitor_or_fallback(2, 1), Some(1)); // second display unplugged
        assert_eq!(monitor_or_fallback(3, 2), Some(2));
        assert_eq!(monitor_or_fallback(0, 2), Some(1));
        assert_eq!(monitor_or_fallback(2, 0), None);
    }

    use super::*;

    fn rule(name: &str, exe: Option<&str>, title: Option<&str>, class: Option<&str>) -> WindowRule {
        WindowRule {
            name: name.into(),
            exe: exe.map(Into::into),
            title: title.map(Into::into),
            class: class.map(Into::into),
            aumid: None,
            desktop: Some(2),
            monitor: None,
            rect: None,
        }
    }

    fn window(id: &str, title: &str, exe: &str, class: &str) -> WindowInfo {
        WindowInfo {
            id: id.into(),
            title: title.into(),
            exe: Some(exe.into()),
            classes: vec![class.to_lowercase(), class.into()],
            aumid: None,
            desktop: Some(1),
            geometry: None,
            active: false,
            minimized: false,
        }
    }

    #[test]
    fn first_matching_rule_wins_and_all_matchers_must_match() {
        let rules = Rules::new(&[
            rule("agents", Some("chrome.exe"), Some(r"^Agents\b"), None),
            rule("any-chrome", None, None, Some("Google-chrome")),
        ])
        .unwrap();
        let agents = window("1", "Agents - Google Chrome", "chrome", "Google-chrome");
        let other = window("2", "Inbox - Google Chrome", "chrome", "Google-chrome");
        let term = window("3", "Agents", "konsole", "konsole");
        assert_eq!(
            rules.find(&agents).unwrap().name,
            "agents",
            "chrome.exe matches chrome"
        );
        assert_eq!(rules.find(&other).unwrap().name, "any-chrome");
        assert!(
            rules.find(&term).is_none(),
            "title alone is not enough when exe is set"
        );
    }

    #[test]
    fn aumid_tells_chrome_profiles_apart() {
        let mut extraction = rule("extraction", Some("chrome.exe"), None, None);
        extraction.aumid = Some(r"\.UserData\.Profile8$".into());
        let rules = Rules::new(&[extraction]).unwrap();
        let mut run = window(
            "1",
            "Example - Google Chrome",
            "chrome.exe",
            "Chrome_WidgetWin_1",
        );
        run.aumid = Some("Chrome.UserData.Profile8".into());
        let mut owner = run.clone();
        owner.aumid = Some("Chrome.UserData.Profile4".into());
        let mut unknown = run.clone();
        unknown.aumid = None;
        let mut profile80 = run.clone();
        profile80.aumid = Some("Chrome.UserData.Profile80".into());
        assert_eq!(rules.find(&run).unwrap().name, "extraction");
        assert!(rules.find(&owner).is_none(), "another profile");
        assert!(
            rules.find(&unknown).is_none(),
            "no AppUserModelID never matches"
        );
        assert!(
            rules.find(&profile80).is_none(),
            "anchored: Profile80 is not Profile8"
        );
    }

    #[test]
    fn plan_skips_the_active_window_and_windows_already_in_place() {
        let mut r = rule("agents", None, Some("^Agents"), None);
        r.rect = Some(Rect::LeftHalf);
        let rules = Rules::new(&[r]).unwrap();
        let mut active = window("a", "Agents 1", "chrome", "c");
        active.active = true;
        let mut there = window("b", "Agents 2", "chrome", "c");
        there.desktop = Some(2);
        let mut minimized = window("c", "Agents 3", "chrome", "c");
        minimized.minimized = true;
        let elsewhere = window("d", "Agents 4", "chrome", "c");
        let unmatched = window("e", "Mail", "thunderbird", "t");
        let p = plan(&rules, &[active, there, minimized, elsewhere, unmatched]);
        assert_eq!(p.skipped, [("a".to_owned(), Skip::Active)]);
        assert_eq!(
            p.actions,
            [
                Action {
                    window: "b".into(),
                    rule: "agents".into(),
                    desktop: None,
                    place: Some((1, Rect::LeftHalf))
                },
                Action {
                    window: "c".into(),
                    rule: "agents".into(),
                    desktop: Some(2),
                    place: None
                },
                Action {
                    window: "d".into(),
                    rule: "agents".into(),
                    desktop: Some(2),
                    place: Some((1, Rect::LeftHalf))
                },
            ]
        );
    }

    #[test]
    fn rects_inside_a_work_area() {
        let area = Area {
            x: 1920,
            y: 30,
            w: 1921,
            h: 1050,
        };
        assert_eq!(
            area.place(Rect::LeftHalf),
            Area {
                x: 1920,
                y: 30,
                w: 960,
                h: 1050
            }
        );
        assert_eq!(
            area.place(Rect::RightHalf),
            Area {
                x: 2880,
                y: 30,
                w: 961,
                h: 1050
            }
        );
        assert_eq!(area.place(Rect::Maximized), area);
        assert_eq!(
            area.place(Rect::Exact {
                x: 10,
                y: 20,
                w: 800,
                h: 600
            }),
            Area {
                x: 1930,
                y: 50,
                w: 800,
                h: 600
            }
        );
        let monitor = Area {
            x: 0,
            y: 0,
            w: 1920,
            h: 1080,
        };
        let workarea = Area {
            x: 0,
            y: 30,
            w: 3840,
            h: 1050,
        };
        assert_eq!(
            monitor.intersect(workarea),
            Some(Area {
                x: 0,
                y: 30,
                w: 1920,
                h: 1050
            })
        );
        assert_eq!(
            monitor.intersect(Area {
                x: 1920,
                y: 0,
                w: 10,
                h: 10
            }),
            None
        );
    }
}
