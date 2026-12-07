// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

// What the panel shows, computed from one poll: units paired into rows (foo.service + foo.timer
// is one "foo"), each row's status, and a one-line summary per machine. Pure, so it is tested
// directly (src/model.test.ts) and the panel stays layout only.
import { MISSED_GRACE_MS } from '../worker/health'
import './protocol'

export type Status = 'failed' | 'overdue' | 'running' | 'scheduled' | 'idle' | 'disabled'

/** One row: a service and/or its timer, or a scheduled task. */
export type UnitRow = {
  /** Unique on the machine: the unit name without `.service`/`.timer` (`user:` kept). */
  key: string
  /** What the row shows: `scraper-merge`, `ci-runner (user)`, `ci-runner-run@987deadd… (user)`. */
  label: string
  service?: TreileUnit
  timer?: TreileUnit
  /** A Windows scheduled task, or any other unit type. */
  other?: TreileUnit
  status: Status
  /** Problems first, then what runs, then what waits. */
  rank: number
}

const RANK: Record<Status, number> = { failed: 0, overdue: 1, running: 2, scheduled: 3, idle: 4, disabled: 5 }

export function msOf(usec: number | undefined): number | undefined {
  return usec === undefined ? undefined : Math.floor(usec / 1000)
}

function label(key: string): string {
  const user = key.startsWith('user:')
  let name = user ? key.slice(5) : key
  // Template instances named by a hash (ci-runner-run@<sha>) are shortened.
  name = name.replace(/@([0-9a-f]{12,})$/i, (_, id: string) => `@${id.slice(0, 8)}…`)
  return user ? `${name} (user)` : name
}

function statusOf(row: Omit<UnitRow, 'status' | 'rank'>, now: number): Status {
  const units = [row.service, row.timer, row.other].filter((u): u is TreileUnit => u !== undefined)
  if (units.some((u) => u.failed)) return 'failed'
  const t = row.timer
  const next = msOf(t?.next_elapse_usec)
  if (t && t.active_state === 'active' && next !== undefined && next < now - MISSED_GRACE_MS) return 'overdue'
  if (units.some((u) => u.active_state === 'active' && u.sub_state === 'running' && u !== t)) return 'running'
  if (row.other?.manager === 'task') {
    if (row.other.sub_state === 'running') return 'running'
    if (row.other.sub_state === 'disabled') return 'disabled'
    return row.other.next_elapse_usec ? 'scheduled' : 'idle'
  }
  if (row.service?.active_state === 'activating') return 'running'
  if (t && t.active_state === 'active') return 'scheduled'
  if (units.every((u) => u.load_state !== 'loaded')) return 'disabled'
  return 'idle'
}

/** Pairs a machine's units into rows, problems first, then by name. */
export function rows(units: TreileUnit[], now: number): UnitRow[] {
  const byKey = new Map<string, Omit<UnitRow, 'status' | 'rank'>>()
  for (const u of units) {
    const m = u.manager !== 'task' ? /^(.*)\.(service|timer)$/.exec(u.name) : null
    const key = m ? m[1] : u.name
    const row = byKey.get(key) ?? { key, label: label(key) }
    if (m?.[2] === 'service') row.service = u
    else if (m?.[2] === 'timer') row.timer = u
    else row.other = u
    byKey.set(key, row)
  }
  return [...byKey.values()]
    .map((r) => {
      const status = statusOf(r, now)
      return { ...r, status, rank: RANK[status] }
    })
    .sort((a, b) => a.rank - b.rank || a.label.localeCompare(b.label))
}

export function needsAttention(r: UnitRow): boolean {
  return r.status === 'failed' || r.status === 'overdue'
}

/** The unit whose journal a row's detail shows: the service (what ran), else the timer. */
export function logUnit(r: UnitRow): TreileUnit | undefined {
  return r.service ?? r.timer ?? (r.other?.manager === 'task' ? undefined : r.other)
}

/** Why a row failed: systemd's result, or its state. */
export function failure(r: UnitRow): string {
  const u = [r.service, r.timer, r.other].find((x) => x?.failed)
  if (!u) return ''
  return u.result && u.result !== 'success' ? u.result : `${u.active_state}`
}

export type Summary = { tone: 'success' | 'warning' | 'danger' | 'neutral'; text: string }

/** One line per machine: `all ok`, `2 failed`, `1 overdue`, `unreachable`. */
export function summary(entry: TreileFleetEntry, now: number): Summary {
  if (!entry.reachable || !entry.machine) return { tone: 'danger', text: 'unreachable' }
  const rs = rows(entry.machine.units, now)
  const failed = rs.filter((r) => r.status === 'failed').length
  const overdue = rs.filter((r) => r.status === 'overdue').length
  if (failed > 0) return { tone: 'danger', text: overdue > 0 ? `${failed} failed · ${overdue} overdue` : `${failed} failed` }
  if (overdue > 0) return { tone: 'warning', text: `${overdue} overdue` }
  if ((entry.machine.errors ?? []).length > 0) return { tone: 'warning', text: 'partial data' }
  return { tone: 'success', text: 'all ok' }
}

/** `linux · 22 units · CPU 12 % · memory 45 %`, from what the agent reports. */
export function machineFacts(m: TreileMachine): string {
  const parts: string[] = [m.os, `${m.units.length} units`]
  if (m.metrics) {
    parts.push(`CPU ${Math.round(m.metrics.cpu_percent)} %`)
    if (m.metrics.memory_total_bytes > 0) {
      parts.push(`memory ${Math.round((100 * m.metrics.memory_used_bytes) / m.metrics.memory_total_bytes)} %`)
    }
  }
  return parts.join(' · ')
}

/** Short, local timestamps: `21:05:32` today, `Dec 1 21:05` before. Level tags for errors and
 *  warnings, so they stand out in a plain-text log. */
export function formatLogs(lines: TreileLogLine[], now: number, maxBytes = 64 * 1024): string {
  const today = new Date(now).toDateString()
  const pad = (n: number) => String(n).padStart(2, '0')
  const text = lines
    .map((l) => {
      const d = new Date(l.time_usec / 1000)
      const time =
        d.toDateString() === today
          ? `${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}`
          : `${d.toLocaleString('en', { month: 'short' })} ${d.getDate()} ${pad(d.getHours())}:${pad(d.getMinutes())}`
      const level = l.priority === undefined ? '' : l.priority <= 3 ? 'ERR ' : l.priority === 4 ? 'WARN ' : ''
      const who = l.identifier ? `${l.identifier}: ` : ''
      return `${time} ${level}${who}${l.message}`
    })
    .join('\n')
  // Keep the newest lines when over the cap.
  return text.length > maxBytes ? text.slice(text.length - maxBytes) : text
}
