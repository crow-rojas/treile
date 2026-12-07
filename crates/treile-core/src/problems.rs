// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! What is wrong in the fleet, judged once in Rust so the plugin, the phone page, MCP and ntfy
//! agree. The rules and keys are those of the plugin's `worker/health.ts` (0.2), plus checks
//! and `always_on`.

use crate::api::{CheckStatus, Fleet, GameModeSetting, GameModeSource, Problem, Severity};

/// A timer whose next run is this far in the past has missed it.
pub const MISSED_GRACE_USEC: u64 = 5 * 60 * 1_000_000;

/// The problems of `fleet` at `now_usec`. A machine listed in `always_on` is a danger when it
/// does not answer; any other only a warning, so a sleeping laptop never pages.
pub fn assess(fleet: &Fleet, always_on: &[String], now_usec: u64) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut push = |key: String, severity, message: String| {
        out.push(Problem {
            key,
            severity,
            message,
        })
    };
    for entry in &fleet.machines {
        let name = &entry.name;
        let Some(m) = entry.machine.as_ref().filter(|_| entry.reachable) else {
            let severity = if always_on.contains(name) {
                Severity::Danger
            } else {
                Severity::Warning
            };
            let why = entry
                .error
                .as_ref()
                .map_or(String::new(), |e| format!(": {e}"));
            push(
                format!("machine:{name}"),
                severity,
                format!("{name} unreachable{why}"),
            );
            continue;
        };
        for u in &m.units {
            if u.failed {
                let why = match u.result.as_deref() {
                    Some(r) if r != "success" => r,
                    _ => u.active_state.as_str(),
                };
                push(
                    format!("unit:{name}/{}", u.name),
                    Severity::Danger,
                    format!("{name}: {} failed ({why})", u.name),
                );
            } else if u.name.ends_with(".timer")
                && u.active_state == "active"
                && u.next_elapse_usec
                    .is_some_and(|next| next + MISSED_GRACE_USEC < now_usec)
            {
                push(
                    format!("missed:{name}/{}", u.name),
                    Severity::Warning,
                    format!("{name}: {} missed its run", u.name),
                );
            }
        }
        for c in &m.checks {
            let severity = match c.status {
                CheckStatus::Fail => Severity::Danger,
                CheckStatus::Warn => Severity::Warning,
                CheckStatus::Ok | CheckStatus::Paused => continue,
            };
            let verb = if severity == Severity::Danger {
                "failed"
            } else {
                "warns"
            };
            let why = c
                .error
                .as_ref()
                .map_or(String::new(), |e| format!(" ({e})"));
            push(
                format!("check:{name}/{}", c.name),
                severity,
                format!("{name}: {} {verb}: {}{why}", c.name, c.summary),
            );
        }
        for e in &m.errors {
            push(
                format!("partial:{name}:{e}"),
                Severity::Warning,
                format!("{name}: {e}"),
            );
        }
    }
    // Game mode is a warning, never a failure: things are paused on purpose.
    for entry in &fleet.machines {
        let Some(g) = entry.machine.as_ref().and_then(|m| m.game_mode.as_ref()) else {
            continue;
        };
        if g.state == GameModeSetting::On {
            let how = match g.source {
                GameModeSource::Manual => "on by hand".to_owned(),
                GameModeSource::Peer => format!(
                    "paused by {}",
                    g.detector.as_deref().unwrap_or("the detector")
                ),
                GameModeSource::Auto => "on".to_owned(),
            };
            push(
                format!("game:{}", entry.name),
                Severity::Warning,
                format!("{}: game mode {how}, {} paused", entry.name, g.paused.len()),
            );
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::allowlist::Manager;
    use crate::api::{
        CheckState, FleetEntry, GameModeRole, GameModeStatus, MachineState, PauseAction, PauseKind,
        UnitState,
    };
    use crate::config::Os;

    const NOW: u64 = 1_796_241_600_000_000;

    fn unit(name: &str) -> UnitState {
        UnitState {
            name: name.into(),
            manager: Manager::System,
            description: String::new(),
            load_state: "loaded".into(),
            active_state: "active".into(),
            sub_state: "running".into(),
            result: Some("success".into()),
            exec_main_status: None,
            active_enter_usec: None,
            next_elapse_usec: None,
            last_trigger_usec: None,
            controllable: false,
            failed: false,
        }
    }

    fn check(name: &str, status: CheckStatus) -> CheckState {
        CheckState {
            name: name.into(),
            status,
            summary: "read 1 page".into(),
            at: None,
            age_secs: None,
            error: None,
        }
    }

    fn machine(name: &str, units: Vec<UnitState>, checks: Vec<CheckState>) -> FleetEntry {
        FleetEntry {
            name: name.into(),
            url: format!("https://{name}.example"),
            reachable: true,
            machine: Some(MachineState {
                config_sha256: None,
                name: name.into(),
                os: Os::Linux,
                version: "0".into(),
                units,
                metrics: None,
                containers: None,
                game_mode: None,
                checks,
                errors: vec![],
            }),
            error: None,
            latency_ms: None,
        }
    }

    fn unreachable(name: &str) -> FleetEntry {
        FleetEntry {
            name: name.into(),
            url: String::new(),
            reachable: false,
            machine: None,
            error: Some("timeout".into()),
            latency_ms: None,
        }
    }

    fn keys(p: &[Problem]) -> Vec<(String, Severity)> {
        p.iter().map(|p| (p.key.clone(), p.severity)).collect()
    }

    #[test]
    fn all_well_is_no_problem() {
        let fleet = Fleet {
            machines: vec![machine(
                "a",
                vec![unit("x.service")],
                vec![check("c", CheckStatus::Ok)],
            )],
            problems: vec![],
        };
        assert_eq!(assess(&fleet, &[], NOW), []);
    }

    #[test]
    fn unreachable_pages_only_for_always_on_machines() {
        let fleet = Fleet {
            machines: vec![unreachable("laptop"), unreachable("server")],
            problems: vec![],
        };
        let p = assess(&fleet, &["server".into()], NOW);
        assert_eq!(
            keys(&p),
            [
                ("machine:laptop".into(), Severity::Warning),
                ("machine:server".into(), Severity::Danger)
            ]
        );
        assert_eq!(p[0].message, "laptop unreachable: timeout");
    }

    #[test]
    fn units_timers_errors_and_game_mode_as_in_the_plugin() {
        let mut failed = unit("merge.service");
        failed.failed = true;
        failed.result = Some("exit-code".into());
        let mut late = unit("late.timer");
        late.next_elapse_usec = Some(NOW - MISSED_GRACE_USEC - 1);
        let mut soon = unit("soon.timer");
        soon.next_elapse_usec = Some(NOW - MISSED_GRACE_USEC + 1);
        let mut a = machine("a", vec![failed, late, soon], vec![]);
        let m = a.machine.as_mut().unwrap();
        m.errors = vec!["user manager: refused".into()];
        m.game_mode = Some(GameModeStatus {
            role: GameModeRole::Peer,
            state: GameModeSetting::On,
            source: GameModeSource::Peer,
            detector: Some("pc".into()),
            since_ms: None,
            lease_until_ms: None,
            paused: vec![PauseAction {
                kind: PauseKind::StopTimer,
                unit: "x.timer".into(),
            }],
            errors: vec![],
        });
        let p = assess(
            &Fleet {
                machines: vec![a],
                problems: vec![],
            },
            &[],
            NOW,
        );
        assert_eq!(
            keys(&p),
            [
                ("unit:a/merge.service".into(), Severity::Danger),
                ("missed:a/late.timer".into(), Severity::Warning),
                ("partial:a:user manager: refused".into(), Severity::Warning),
                ("game:a".into(), Severity::Warning),
            ]
        );
        assert_eq!(p[0].message, "a: merge.service failed (exit-code)");
        assert_eq!(p[3].message, "a: game mode paused by pc, 1 paused");
    }

    #[test]
    fn checks_fail_warn_and_pause() {
        let mut invalid = check("b", CheckStatus::Warn);
        invalid.error = Some("invalid JSON".into());
        let fleet = Fleet {
            machines: vec![machine(
                "a",
                vec![],
                vec![
                    check("f", CheckStatus::Fail),
                    invalid,
                    check("p", CheckStatus::Paused),
                ],
            )],
            problems: vec![],
        };
        let p = assess(&fleet, &[], NOW);
        assert_eq!(
            keys(&p),
            [
                ("check:a/f".into(), Severity::Danger),
                ("check:a/b".into(), Severity::Warning)
            ]
        );
        assert_eq!(p[0].message, "a: f failed: read 1 page");
        assert_eq!(p[1].message, "a: b warns: read 1 page (invalid JSON)");
    }
}
