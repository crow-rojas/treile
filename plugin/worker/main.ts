// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

// The Treile worker. It runs on the desktop machine (Orca always starts workers there) and polls
// the agent at the `seedUrl` setting over the tailnet: panels cannot reach the network (spec D2).
// It keeps nothing it cannot rebuild from one poll, because Orca may stop a worker at any time.
import type { OrcaWorkerApi } from 'orca/worker'
import '../src/protocol'
import { ALERTS_KEY, alertStep, assess, notification, parseAlerts } from './health'

const FETCH_TIMEOUT_MS = 5000
/** The agent waits up to 5 s for a unit's job to finish before it answers. */
const ACTION_TIMEOUT_MS = 12000
const DEFAULT_POLL_SECONDS = 15
const MIN_POLL_SECONDS = 5
const DEFAULT_LOG_LINES = 200
const MAX_LOG_LINES = 2000

let timer: ReturnType<typeof setInterval> | undefined

/** `https://host/` -> `https://host`; null unless it is an http(s) URL. */
export function normalizeUrl(value: unknown): string | null {
  if (typeof value !== 'string' || value.trim() === '') return null
  try {
    const url = new URL(value.trim())
    if (url.protocol !== 'https:' && url.protocol !== 'http:') return null
    return url.origin
  } catch {
    return null
  }
}

function pollSeconds(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value)
    ? Math.max(MIN_POLL_SECONDS, value)
    : DEFAULT_POLL_SECONDS
}

async function getJson(url: string, init: { method?: 'POST'; timeoutMs?: number } = {}): Promise<unknown> {
  const response = await fetch(url, {
    method: init.method ?? 'GET',
    signal: AbortSignal.timeout(init.timeoutMs ?? FETCH_TIMEOUT_MS),
    headers: { accept: 'application/json' }
  })
  if (!response.ok) {
    let detail = ''
    try {
      const body = (await response.json()) as { error?: unknown }
      if (typeof body.error === 'string') detail = `: ${body.error}`
    } catch {
      // not JSON
    }
    throw new Error(`HTTP ${response.status}${detail}`)
  }
  return response.json()
}

/** POST with a JSON body; same errors as getJson. */
async function postJson(url: string, body: unknown): Promise<unknown> {
  const response = await fetch(url, {
    method: 'POST',
    signal: AbortSignal.timeout(ACTION_TIMEOUT_MS),
    headers: { accept: 'application/json', 'content-type': 'application/json' },
    body: JSON.stringify(body)
  })
  if (!response.ok) {
    let detail = ''
    try {
      const err = (await response.json()) as { error?: unknown }
      if (typeof err.error === 'string') detail = `: ${err.error}`
    } catch {
      // not JSON
    }
    throw new Error(`HTTP ${response.status}${detail}`)
  }
  return response.json()
}

function describe(error: unknown): string {
  if (error instanceof Error) {
    if (error.name === 'TimeoutError') return `no answer in ${FETCH_TIMEOUT_MS / 1000} s`
    const cause = (error as Error & { cause?: unknown }).cause
    return cause instanceof Error ? `${error.message} (${cause.message})` : error.message
  }
  return String(error)
}

export default function activate(orca: OrcaWorkerApi): void {
  let view: TreileFleetView = { seedUrl: null, fetchedAt: null, error: null, machines: [] }
  let inflight: Promise<TreileFleetView> | null = null
  let interval = DEFAULT_POLL_SECONDS

  async function poll(): Promise<TreileFleetView> {
    const seedUrl = normalizeUrl(await orca.settings.get('seedUrl'))
    if (seedUrl === null) {
      view = { seedUrl: null, fetchedAt: null, error: null, machines: [] }
    } else {
      try {
        const fleet = (await getJson(`${seedUrl}/api/v1/fleet`)) as { machines?: unknown; problems?: unknown }
        if (!Array.isArray(fleet.machines)) throw new Error('the agent answered without machines')
        view = { seedUrl, fetchedAt: Date.now(), error: null, machines: fleet.machines as TreileFleetEntry[] }
        if (Array.isArray(fleet.problems)) view.problems = fleet.problems as TreileProblem[]
      } catch (error) {
        // Keep the last machines so the panel does not blank on one missed poll.
        const machines = view.seedUrl === seedUrl ? view.machines : []
        view = { seedUrl, fetchedAt: Date.now(), error: describe(error), machines }
      }
    }
    orca.panels.post('fleet.changed', view)
    await reflect(view)
    return view
  }

  let lastBar = ''

  /** The status bar item and notifications follow each poll (plan task 6). A failure here is
   *  logged and never fails the poll. */
  async function reflect(current: TreileFleetView): Promise<void> {
    const now = Date.now()
    const light = assess(current, now)
    const bar = { id: 'fleet', text: light.text, tone: light.tone, tooltip: light.tooltip }
    const signature = JSON.stringify(bar)
    if (signature !== lastBar && orca.host.has('statusBar.update')) {
      try {
        await orca.host.call('statusBar.update', bar)
        lastBar = signature
      } catch (error) {
        orca.log(`status bar update failed: ${describe(error)}`)
      }
    }
    try {
      const stored = parseAlerts(await orca.storage.get(ALERTS_KEY))
      const { alerts, notify } = alertStep(stored, light.problems, now)
      // Stored before notifying, so a restart in between cannot notify twice.
      if (JSON.stringify(alerts) !== JSON.stringify(stored)) await orca.storage.set(ALERTS_KEY, alerts)
      if (notify.length > 0) await orca.host.call('notifications.show', notification(notify))
    } catch (error) {
      orca.log(`notification failed: ${describe(error)}`)
    }
  }

  /** One poll at a time; callers arriving meanwhile share it. */
  function pollOnce(): Promise<TreileFleetView> {
    inflight ??= poll().finally(() => {
      inflight = null
    })
    return inflight
  }

  async function schedule(): Promise<void> {
    interval = pollSeconds(await orca.settings.get('pollSeconds'))
    if (timer !== undefined) clearInterval(timer)
    timer = setInterval(() => void pollOnce(), interval * 1000)
    // Node timers have unref(); do not keep the worker process alive for the poll alone.
    ;(timer as { unref?: () => void }).unref?.()
  }

  orca.panels.handle('fleet.get', async () => {
    const stale = view.fetchedAt === null || Date.now() - view.fetchedAt > interval * 1000
    return stale || view.seedUrl === null ? pollOnce() : view
  })

  orca.panels.handle('fleet.refresh', () => pollOnce())

  // The status bar item's command: poll now and say what the light shows.
  orca.commands.register('treile.refresh', async () => {
    return assess(await pollOnce(), Date.now()).tooltip
  })

  /** POSTs a game mode setting to the machine that decides, through its serve URL (changes
   *  exist only on the tailnet listener), then polls again. */
  async function setGameMode(decide: (current: TreileGameMode) => 'on' | 'off' | 'auto'): Promise<string> {
    const fleet = await pollOnce()
    const detector = fleet.machines.find((m) => m.machine?.game_mode?.role === 'detector')
    const g = detector?.machine?.game_mode
    if (!detector || !g) {
      const named = fleet.machines.map((m) => m.machine?.game_mode?.detector).find((d) => d !== undefined)
      throw new Error(
        named ? `Game mode is decided on ${named}, which is not reachable now.` : 'No machine in the fleet has game mode.'
      )
    }
    const base = normalizeUrl(detector.url)
    if (base === null) throw new Error(`machine ${detector.name} has no usable url`)
    const mode = decide(g)
    let next: TreileGameMode
    try {
      next = (await postJson(`${base}/api/v1/game-mode`, { mode })) as TreileGameMode
    } catch (error) {
      throw new Error(`Game mode on ${detector.name}: ${describe(error)}`)
    }
    orca.log(`game mode ${mode} on ${detector.name}: now ${next.state}`)
    void pollOnce()
    const how = next.source === 'manual' ? ' (by hand until set to automatic)' : ' (automatic)'
    return `Game mode ${next.state}${how}, ${next.paused.length} paused on ${detector.name}.`
  }

  orca.commands.register('treile.gameMode.toggle', () => setGameMode((g) => (g.state === 'on' ? 'off' : 'on')))
  orca.commands.register('treile.gameMode.auto', () => setGameMode(() => 'auto'))

  /** A restarted worker starts with no fleet while open panels still show one: poll once
   *  before refusing a machine this worker has not seen yet. */
  async function knows(machine: string): Promise<void> {
    if (!view.machines.some((m) => m.name === machine)) await pollOnce()
  }

  orca.panels.handle('unit.logs', async ({ machine, unit, lines }) => {
    await knows(machine)
    const index = view.machines.findIndex((m) => m.name === machine)
    if (index < 0 || view.seedUrl === null) {
      throw Object.assign(new Error(`unknown machine ${machine}`), { code: 'invalid_params' })
    }
    // The answering agent lists itself first; reach it through the seed URL the person set (it
    // may be a loopback or a different name than its own `url`). Peers by their own `url`.
    const base = index === 0 ? view.seedUrl : normalizeUrl(view.machines[index].url)
    if (base === null) {
      throw Object.assign(new Error(`machine ${machine} has no usable url`), { code: 'invalid_params' })
    }
    const count = Math.min(MAX_LOG_LINES, Math.max(1, Math.floor(lines ?? DEFAULT_LOG_LINES)))
    try {
      return (await getJson(
        `${base}/api/v1/units/${encodeURIComponent(unit)}/logs?lines=${count}`
      )) as { unit: string; lines: TreileLogLine[] }
    } catch (error) {
      throw Object.assign(new Error(describe(error)), { code: 'unavailable' })
    }
  })

  orca.panels.handle('unit.restart', async ({ machine, unit }) => {
    await knows(machine)
    const entry = view.machines.find((m) => m.name === machine)
    if (!entry?.machine?.units.some((u) => u.name === unit && u.controllable)) {
      throw Object.assign(new Error(`${unit} on ${machine} is not a controllable unit`), {
        code: 'invalid_params'
      })
    }
    // Always the machine's own serve URL, even for the seed machine: changes exist only on the
    // tailnet listener, and the seed URL may be the read-only loopback one.
    const base = normalizeUrl(entry.url)
    if (base === null) {
      throw Object.assign(new Error(`machine ${machine} has no usable url`), { code: 'invalid_params' })
    }
    let result: TreileUnitActionResult
    try {
      result = (await getJson(`${base}/api/v1/units/${encodeURIComponent(unit)}/restart`, {
        method: 'POST',
        timeoutMs: ACTION_TIMEOUT_MS
      })) as TreileUnitActionResult
    } catch (error) {
      const text =
        error instanceof Error && error.name === 'TimeoutError'
          ? `no answer in ${ACTION_TIMEOUT_MS / 1000} s`
          : describe(error)
      throw Object.assign(new Error(text), { code: 'unavailable' })
    }
    orca.log(`restart ${unit} on ${machine}: ${result.result ?? 'queued'}`)
    void pollOnce()
    return result
  })

  orca.settings.onDidChange(() => {
    void schedule().then(() => pollOnce())
  })

  // With status bar items Orca starts the worker when the plugin is enabled: poll right away.
  void schedule().then(() => pollOnce())
}

export function deactivate(): void {
  if (timer !== undefined) clearInterval(timer)
  timer = undefined
}
