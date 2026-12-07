// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

// The fleet's traffic light (plan task 6) and when to notify about it. Pure functions of the last
// poll and the clock, so the worker stays rebuildable from one poll and the rules are testable.
import '../src/protocol'

export type Tone = 'neutral' | 'success' | 'warning' | 'danger'

/** One reason the light is not green. `key` names the thing, so a repeat is recognised. */
export type Problem = TreileProblem

export type Light = { tone: Tone; text: string; tooltip: string; problems: Problem[] }

/** A timer whose next run is this far in the past has missed it. */
export const MISSED_GRACE_MS = 5 * 60 * 1000

export function assess(view: TreileFleetView, now: number): Light {
  if (view.seedUrl === null) {
    return { tone: 'neutral', text: 'Fleet', tooltip: 'Treile: set Agent URL in Settings → Plugins → Treile', problems: [] }
  }
  if (view.fetchedAt === null) {
    return { tone: 'neutral', text: 'Fleet', tooltip: 'Treile: waiting for the first poll', problems: [] }
  }
  const problems: Problem[] = []
  if (view.error !== null) {
    problems.push({ key: `agent:${view.seedUrl}`, severity: 'danger', message: `agent at ${view.seedUrl}: ${view.error}` })
  }
  // Without a fresh answer the machines below are the previous poll's; do not judge them again.
  const machines = view.error === null ? view.machines : []
  if (view.error === null && view.problems) {
    // A 0.3 agent judged the fleet itself (treile-core problems.rs): its word wins.
    problems.push(...view.problems)
  } else {
    problems.push(...legacyProblems(machines, now))
  }
  return light(problems, machines)
}

/** The rules for 0.2 agents, which send no `problems`. treile-core problems.rs mirrors them. */
function legacyProblems(machines: TreileFleetEntry[], now: number): Problem[] {
  const problems: Problem[] = []
  for (const entry of machines) {
    if (!entry.reachable || !entry.machine) {
      problems.push({ key: `machine:${entry.name}`, severity: 'danger', message: `${entry.name} unreachable${entry.error ? `: ${entry.error}` : ''}` })
      continue
    }
    for (const u of entry.machine.units) {
      if (u.failed) {
        const why = u.result && u.result !== 'success' ? u.result : u.active_state
        problems.push({ key: `unit:${entry.name}/${u.name}`, severity: 'danger', message: `${entry.name}: ${u.name} failed (${why})` })
      } else if (
        u.name.endsWith('.timer') &&
        u.active_state === 'active' &&
        u.next_elapse_usec !== undefined &&
        u.next_elapse_usec / 1000 < now - MISSED_GRACE_MS
      ) {
        problems.push({ key: `missed:${entry.name}/${u.name}`, severity: 'warning', message: `${entry.name}: ${u.name} missed its run` })
      }
    }
    for (const e of entry.machine.errors ?? []) {
      problems.push({ key: `partial:${entry.name}:${e}`, severity: 'warning', message: `${entry.name}: ${e}` })
    }
  }
  // Game mode is a warning, never a failure: things are paused on purpose (plan task 8).
  for (const entry of machines) {
    const g = entry.machine?.game_mode
    if (g?.state === 'on') {
      const how = g.source === 'manual' ? 'on by hand' : g.source === 'peer' ? `paused by ${g.detector ?? 'the detector'}` : 'on'
      problems.push({
        key: `game:${entry.name}`,
        severity: 'warning',
        message: `${entry.name}: game mode ${how}, ${g.paused.length} paused`
      })
    }
  }
  return problems
}

function light(problems: Problem[], machines: TreileFleetEntry[]): Light {
  const dangers = problems.filter((p) => p.severity === 'danger').length
  const tone: Tone = dangers > 0 ? 'danger' : problems.length > 0 ? 'warning' : 'success'
  const units = machines.reduce((n, m) => n + (m.machine?.units.length ?? 0), 0)
  const tooltip =
    problems.length === 0
      ? `Treile: ${machines.length} machine(s), ${units} unit(s), all ok`
      : ['Treile:', ...problems.slice(0, 10).map((p) => `• ${p.message}`), ...(problems.length > 10 ? [`… and ${problems.length - 10} more`] : [])].join('\n')
  return { tone, text: problems.length === 0 ? 'Fleet' : `Fleet ${problems.length}`, tooltip, problems }
}

/** After a notification, the same problem stays quiet this long even if it clears and returns. */
export const COOLDOWN_MS = 60 * 60 * 1000

/** Kept in `storage` under {@link ALERTS_KEY}: per problem key, when it was last notified and
 *  whether it is still a problem. */
export type Alerts = Record<string, { notifiedAt: number; active: boolean }>
export const ALERTS_KEY = 'alerts'

/** Which danger problems to notify now, and the alerts to store. A problem notifies when it
 *  becomes a problem (a transition), unless it was notified within the cooldown. */
export function alertStep(previous: Alerts, problems: Problem[], now: number): { alerts: Alerts; notify: Problem[] } {
  const dangers = new Map(problems.filter((p) => p.severity === 'danger').map((p) => [p.key, p]))
  const alerts: Alerts = {}
  const notify: Problem[] = []
  for (const [key, problem] of dangers) {
    const before = previous[key]
    if (before?.active) {
      alerts[key] = before
    } else if (before && now - before.notifiedAt < COOLDOWN_MS) {
      alerts[key] = { notifiedAt: before.notifiedAt, active: true }
    } else {
      alerts[key] = { notifiedAt: now, active: true }
      notify.push(problem)
    }
  }
  // Cleared problems are kept, inactive, until their cooldown ends.
  for (const [key, before] of Object.entries(previous)) {
    if (!dangers.has(key) && now - before.notifiedAt < COOLDOWN_MS) {
      alerts[key] = { notifiedAt: before.notifiedAt, active: false }
    }
  }
  return { alerts, notify }
}

/** One notification for everything that turned bad in a poll. */
export function notification(problems: Problem[]): { title: string; body: string } {
  if (problems.length === 1) return { title: 'Treile: problem in the fleet', body: problems[0].message }
  return {
    title: `Treile: ${problems.length} problems in the fleet`,
    body: problems
      .slice(0, 5)
      .map((p) => p.message)
      .concat(problems.length > 5 ? [`… and ${problems.length - 5} more`] : [])
      .join('\n')
  }
}

/** Reads stored alerts defensively: storage holds whatever an older version wrote. */
export function parseAlerts(value: unknown): Alerts {
  if (typeof value !== 'object' || value === null || Array.isArray(value)) return {}
  const alerts: Alerts = {}
  for (const [key, v] of Object.entries(value as Record<string, unknown>)) {
    const a = v as { notifiedAt?: unknown; active?: unknown }
    if (typeof a?.notifiedAt === 'number' && typeof a.active === 'boolean') {
      alerts[key] = { notifiedAt: a.notifiedAt, active: a.active }
    }
  }
  return alerts
}
