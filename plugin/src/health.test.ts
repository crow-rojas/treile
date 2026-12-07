// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

// The traffic light and notification rules (worker/health.ts), then the worker driving the status
// bar item and notifications over a mock host.
import { afterEach, assert, mockHost, mountWorker, test } from 'orca/testing'
import { COOLDOWN_MS, MISSED_GRACE_MS, alertStep, assess, notification, parseAlerts } from '../worker/health'
import * as main from '../worker/main'
import { crowpcDev, unit } from './fixtures'

const NOW = Date.UTC(2026, 11, 2, 20, 0, 0)
const SEED = 'https://crowpc-dev.tailnet.ts.net'

function view(machines: TreileFleetEntry[], error: string | null = null): TreileFleetView {
  return { seedUrl: SEED, fetchedAt: NOW, error, machines }
}

function machine(name: string, units: TreileUnit[], errors: string[] = []): TreileFleetEntry {
  return { name, url: `https://${name}.tailnet.ts.net`, reachable: true, machine: { name, os: 'linux', version: '0', units, errors } }
}

test('neutral without an agent URL or before the first poll', () => {
  assert.equal(assess({ seedUrl: null, fetchedAt: null, error: null, machines: [] }, NOW).tone, 'neutral')
  assert.equal(assess({ seedUrl: SEED, fetchedAt: null, error: null, machines: [] }, NOW).tone, 'neutral')
})

test('green when every unit is fine', () => {
  const light = assess(view([machine('a', [unit('x.service'), unit('y.timer', { next_elapse_usec: (NOW + 60_000) * 1000 })])]), NOW)
  assert.deepEqual([light.tone, light.text, light.problems], ['success', 'Fleet', []])
  assert.match(light.tooltip, /1 machine\(s\), 2 unit\(s\), all ok/)
})

test('red for a failed unit, an unreachable machine or an unreachable agent', () => {
  let light = assess(view([crowpcDev]), NOW)
  assert.equal(light.tone, 'danger')
  assert.deepEqual(light.problems.map((p) => p.key), ['unit:crowpc-dev/scraper-merge.service'])
  assert.match(light.tooltip, /crowpc-dev: scraper-merge\.service failed \(exit-code\)/)
  assert.equal(light.text, 'Fleet 1')

  light = assess(view([machine('a', []), { name: 'crowpc', url: 'https://c', reachable: false, error: 'timeout' }]), NOW)
  assert.deepEqual(light.problems.map((p) => p.message), ['crowpc unreachable: timeout'])

  // The agent did not answer: only that, not the stale machines of the previous poll.
  light = assess(view([crowpcDev], 'no answer in 5 s'), NOW)
  assert.deepEqual(light.problems.map((p) => p.key), [`agent:${SEED}`])
})

test('yellow for a timer that missed its run, or partial data', () => {
  const late = (NOW - MISSED_GRACE_MS - 1000) * 1000
  const onTime = (NOW - MISSED_GRACE_MS + 60_000) * 1000
  let light = assess(view([machine('a', [unit('late.timer', { next_elapse_usec: late }), unit('soon.timer', { next_elapse_usec: onTime })])]), NOW)
  assert.equal(light.tone, 'warning')
  assert.deepEqual(light.problems.map((p) => p.message), ['a: late.timer missed its run'])
  light = assess(view([machine('a', [], ['user manager: connection refused'])]), NOW)
  assert.equal(light.tone, 'warning')
})

test('notifies once per transition, with a cooldown across flapping', () => {
  const fail = [{ key: 'unit:a/x', severity: 'danger' as const, message: 'a: x failed' }]
  const warn = [{ key: 'missed:a/t', severity: 'warning' as const, message: 'a: t missed' }]
  let step = alertStep({}, fail, NOW)
  assert.equal(step.notify.length, 1)
  step = alertStep(step.alerts, fail, NOW + 60_000)
  assert.equal(step.notify.length, 0, 'still failing: no repeat')
  step = alertStep(step.alerts, [], NOW + 120_000)
  assert.deepEqual(step.alerts, { 'unit:a/x': { notifiedAt: NOW, active: false } })
  step = alertStep(step.alerts, fail, NOW + 180_000)
  assert.equal(step.notify.length, 0, 'failed again within the cooldown')
  step = alertStep(step.alerts, [], NOW + 240_000)
  step = alertStep(step.alerts, fail, NOW + COOLDOWN_MS + 1)
  assert.equal(step.notify.length, 1, 'failed again after the cooldown')
  assert.equal(alertStep({}, warn, NOW).notify.length, 0, 'warnings never notify')
  assert.deepEqual(alertStep({ old: { notifiedAt: NOW - COOLDOWN_MS - 1, active: false } }, [], NOW).alerts, {})
})

test('one notification for several problems; stored alerts are read defensively', () => {
  const many = [1, 2, 3, 4, 5, 6, 7].map((i) => ({ key: `k${i}`, severity: 'danger' as const, message: `m${i}` }))
  const n = notification(many)
  assert.equal(n.title, 'Treile: 7 problems in the fleet')
  assert.match(n.body, /m5\n… and 2 more$/)
  assert.deepEqual(parseAlerts({ a: { notifiedAt: 1, active: true }, b: { notifiedAt: 'x' }, c: 3 }), { a: { notifiedAt: 1, active: true } })
  assert.deepEqual(parseAlerts(['x']), {})
  assert.deepEqual(parseAlerts(null), {})
})

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

function agentAnswers(next: () => unknown): void {
  globalThis.fetch = (async () =>
    new Response(JSON.stringify(next()), { status: 200, headers: { 'content-type': 'application/json' } })) as typeof fetch
}

test('worker: the status bar turns red and one notification shows; green again after recovery', async () => {
  let units = crowpcDev.machine!.units
  agentAnswers(() => ({ machines: [{ ...crowpcDev, machine: { ...crowpcDev.machine!, units } }] }))
  const host = mockHost({ settings: { seedUrl: SEED } })
  const worker = await mountWorker(main, { host })
  await worker.request('fleet.refresh')
  await worker.request('fleet.refresh')

  const bars = host.callsOf('statusBar.update') as { tone: string; tooltip: string }[]
  assert.equal(bars.at(-1)?.tone, 'danger')
  assert.match(bars.at(-1)?.tooltip ?? '', /scraper-merge\.service failed/)
  const shown = host.callsOf('notifications.show') as { title: string; body: string }[]
  assert.deepEqual(shown, [{ title: 'Treile: problem in the fleet', body: 'crowpc-dev: scraper-merge.service failed (exit-code)' }])
  assert.ok(Object.keys(host.data().storage.alerts as object).includes('unit:crowpc-dev/scraper-merge.service'))

  units = units.map((u) => (u.failed ? unit(u.name) : u))
  assert.match(String(await worker.command('treile.refresh')), /all ok/)
  assert.equal((host.callsOf('statusBar.update') as { tone: string }[]).at(-1)?.tone, 'success')
  assert.equal(host.callsOf('notifications.show').length, 1)
  assert.deepEqual(worker.refusals, [])
  await worker.deactivate()
})

test('worker: an unchanged light is not sent again', async () => {
  agentAnswers(() => ({ machines: [machine('a', [unit('x.service')])] }))
  const host = mockHost({ settings: { seedUrl: SEED } })
  const worker = await mountWorker(main, { host })
  await worker.request('fleet.refresh')
  await worker.request('fleet.refresh')
  await worker.request('fleet.refresh')
  assert.equal(host.callsOf('statusBar.update').length, 1)
  await worker.deactivate()
})

test('game mode on is a warning naming who paused what', () => {
  const peer = machine('crowpc-dev', [unit('x.service')])
  peer.machine!.game_mode = {
    role: 'peer',
    state: 'on',
    source: 'peer',
    detector: 'crowpc',
    paused: [{ kind: 'stop_timer', unit: 'scraper-a.timer' }, { kind: 'freeze', unit: 'scraper-b.service' }]
  }
  const light = assess(view([peer]), NOW)
  assert.equal(light.tone, 'warning')
  assert.deepEqual(light.problems.map((p) => p.message), ['crowpc-dev: game mode paused by crowpc, 2 paused'])
  peer.machine!.game_mode = { ...peer.machine!.game_mode, state: 'off', paused: [] }
  assert.equal(assess(view([peer]), NOW).tone, 'success')
})

test('a 0.3 agent judges the fleet itself: its problems win over the local rules', () => {
  const judged: TreileProblem[] = [
    { key: 'check:a/scraper-a', severity: 'danger', message: 'a: scraper-a failed: no report for 7d 2h' },
    { key: 'machine:laptop', severity: 'warning', message: 'laptop unreachable: timeout' }
  ]
  // The local rules would call the unreachable laptop a danger; the agent knows it sleeps.
  const machines = [machine('a', [unit('x.service')]), { name: 'laptop', url: 'https://l', reachable: false, error: 'timeout' }]
  let light = assess({ ...view(machines), problems: judged }, NOW)
  assert.deepEqual(light.problems, judged)
  assert.equal(light.tone, 'danger')
  assert.equal(light.text, 'Fleet 2')

  // Without problems (a 0.2 agent), the local rules still run.
  light = assess(view(machines), NOW)
  assert.deepEqual(light.problems.map((p) => [p.key, p.severity]), [['machine:laptop', 'danger']])

  // A failed poll shows only the agent problem, never the stale judged ones.
  light = assess({ ...view(machines, 'no answer in 5 s'), problems: judged }, NOW)
  assert.deepEqual(light.problems.map((p) => p.key), [`agent:${SEED}`])
})

test('worker: problems from the agent drive the light and notify once', async () => {
  const problems = [{ key: 'check:crowpc-dev/backup-db', severity: 'danger', message: 'crowpc-dev: backup-db failed: disk full' }]
  agentAnswers(() => ({ machines: [machine('crowpc-dev', [unit('x.service')])], problems }))
  const host = mockHost({ settings: { seedUrl: SEED } })
  const worker = await mountWorker(main, { host })
  await worker.request('fleet.refresh')
  await worker.request('fleet.refresh')
  assert.equal((host.callsOf('statusBar.update') as { tone: string }[]).at(-1)?.tone, 'danger')
  assert.deepEqual(host.callsOf('notifications.show'), [{ title: 'Treile: problem in the fleet', body: 'crowpc-dev: backup-db failed: disk full' }])
  await worker.deactivate()
})
