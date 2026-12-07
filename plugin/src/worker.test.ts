// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

// Runs worker/main.ts's activate(orca) over a mock host, with `fetch` stubbed as the agent.
import { afterEach, assert, mockHost, mountWorker, test } from 'orca/testing'
import * as main from '../worker/main'
import { fleet, logLines } from './fixtures'

const realFetch = globalThis.fetch
afterEach(() => {
  globalThis.fetch = realFetch
})

/** Stubs fetch with `routes` (exact URL -> [status, body]) and records the URLs asked. */
function agent(routes: Record<string, [number, unknown]>): string[] {
  const asked: string[] = []
  globalThis.fetch = (async (input: string | URL) => {
    const url = String(input)
    asked.push(url)
    const route = routes[url]
    if (!route) throw new TypeError('fetch failed', { cause: new Error('connect ECONNREFUSED') })
    return new Response(JSON.stringify(route[1]), { status: route[0], headers: { 'content-type': 'application/json' } })
  }) as typeof fetch
  return asked
}

test('normalizeUrl accepts only http(s) origins', () => {
  assert.equal(main.normalizeUrl('https://crowpc-dev.tailnet.ts.net/'), 'https://crowpc-dev.tailnet.ts.net')
  assert.equal(main.normalizeUrl(' http://127.0.0.1:7307/api '), 'http://127.0.0.1:7307')
  for (const bad of ['', 'crowpc-dev', 'file:///etc/passwd', 'javascript:alert(1)', 42, null]) {
    assert.equal(main.normalizeUrl(bad), null, String(bad))
  }
})

test('without a seed URL it reports that and fetches nothing', async () => {
  const asked = agent({})
  const worker = await mountWorker(main, { host: mockHost() })
  const view = await worker.request('fleet.get')
  assert.deepEqual(view, { seedUrl: null, fetchedAt: null, error: null, machines: [] })
  assert.deepEqual(asked, [])
  await worker.deactivate()
})

test('polls the fleet from the seed URL and posts it to panels', async () => {
  const asked = agent({ 'http://127.0.0.1:7307/api/v1/fleet': [200, fleet] })
  const worker = await mountWorker(main, { host: mockHost({ settings: { seedUrl: 'http://127.0.0.1:7307/' } }) })
  const view = await worker.request('fleet.get')
  assert.equal(view.seedUrl, 'http://127.0.0.1:7307')
  assert.equal(view.error, null)
  assert.equal(view.machines[0].name, 'crowpc-dev')
  // A second get within the poll interval answers from memory.
  await worker.request('fleet.get')
  assert.deepEqual(asked, ['http://127.0.0.1:7307/api/v1/fleet'])
  assert.equal(worker.posts.at(-1)?.event, 'fleet.changed')
  assert.deepEqual(worker.refusals, [])
  await worker.deactivate()
})

test('a refused or unreachable agent becomes an error, keeping the last machines', async () => {
  agent({ 'https://a.ts.net/api/v1/fleet': [200, fleet] })
  const worker = await mountWorker(main, { host: mockHost({ settings: { seedUrl: 'https://a.ts.net' } }) })
  await worker.request('fleet.get')
  agent({ 'https://a.ts.net/api/v1/fleet': [403, { error: 'not an allowed Tailscale login' }] })
  let view = await worker.request('fleet.refresh')
  assert.equal(view.error, 'HTTP 403: not an allowed Tailscale login')
  assert.equal(view.machines.length, 1)
  agent({})
  view = await worker.request('fleet.refresh')
  assert.equal(view.error, 'fetch failed (connect ECONNREFUSED)')
  await worker.deactivate()
})

test('unit logs go to the seed for the answering machine, with the unit name encoded', async () => {
  const asked = agent({
    'http://127.0.0.1:7307/api/v1/fleet': [200, fleet],
    'http://127.0.0.1:7307/api/v1/units/user%3Aci-runner.service/logs?lines=200': [
      200,
      { unit: 'user:ci-runner.service', lines: logLines }
    ]
  })
  const worker = await mountWorker(main, { host: mockHost({ settings: { seedUrl: 'http://127.0.0.1:7307' } }) })
  await worker.request('fleet.get')
  const logs = await worker.request('unit.logs', { machine: 'crowpc-dev', unit: 'user:ci-runner.service' })
  assert.equal(logs.lines.length, 2)
  assert.equal(asked.length, 2)

  await assert.rejects(worker.request('unit.logs', { machine: 'ghost', unit: 'x.service' }), /unknown machine/)
  await assert.rejects(
    worker.request('unit.logs', { machine: 'crowpc-dev', unit: 'sshd.service' }),
    /ECONNREFUSED|fetch failed/
  )
  await worker.deactivate()
})

test('restart posts to the machine serve URL, never the loopback seed, then polls again', async () => {
  const calls: string[] = []
  const restarted = { unit: 'scraper-merge.service', action: 'restart', job: '/org/freedesktop/systemd1/job/7', result: 'done' }
  globalThis.fetch = (async (input: string | URL, init?: RequestInit) => {
    const url = String(input)
    calls.push(`${init?.method ?? 'GET'} ${url}`)
    const body =
      url === 'https://crowpc-dev.tailnet.ts.net/api/v1/units/scraper-merge.service/restart'
        ? restarted
        : url === 'http://127.0.0.1:7307/api/v1/fleet'
          ? fleet
          : null
    if (body === null) throw new TypeError('fetch failed', { cause: new Error('connect ECONNREFUSED') })
    return new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json' } })
  }) as typeof fetch
  const worker = await mountWorker(main, { host: mockHost({ settings: { seedUrl: 'http://127.0.0.1:7307' } }) })
  await worker.request('fleet.get')
  const result = await worker.request('unit.restart', { machine: 'crowpc-dev', unit: 'scraper-merge.service' })
  assert.deepEqual(result, restarted)
  await worker.request('fleet.get')
  assert.deepEqual(calls.slice(0, 3), [
    'GET http://127.0.0.1:7307/api/v1/fleet',
    'POST https://crowpc-dev.tailnet.ts.net/api/v1/units/scraper-merge.service/restart',
    'GET http://127.0.0.1:7307/api/v1/fleet'
  ])

  // Units the agent does not mark controllable are refused before any change is sent (an
  // unknown machine costs one fleet poll first: the worker may have restarted).
  const posts = () => calls.filter((c) => c.startsWith('POST')).length
  const before = posts()
  await assert.rejects(
    worker.request('unit.restart', { machine: 'crowpc-dev', unit: 'orca-serve.service' }),
    /not a controllable unit/
  )
  await assert.rejects(
    worker.request('unit.restart', { machine: 'ghost', unit: 'scraper-merge.service' }),
    /not a controllable unit/
  )
  assert.equal(posts(), before)
  await worker.deactivate()
})

test('a refused restart carries the agent reason', async () => {
  agent({
    'https://a.ts.net/api/v1/fleet': [200, fleet],
    'https://crowpc-dev.tailnet.ts.net/api/v1/units/scraper-site-a.timer/restart': [
      403,
      { error: 'unit is not in control' }
    ]
  })
  const worker = await mountWorker(main, { host: mockHost({ settings: { seedUrl: 'https://a.ts.net' } }) })
  await worker.request('fleet.get')
  await assert.rejects(
    worker.request('unit.restart', { machine: 'crowpc-dev', unit: 'scraper-site-a.timer' }),
    /HTTP 403: unit is not in control/
  )
  await worker.deactivate()
})

function gameFleet(state: 'on' | 'off', source: 'auto' | 'manual' = 'auto') {
  const crowpc: TreileFleetEntry = {
    name: 'crowpc',
    url: 'https://crowpc.tailnet.ts.net',
    reachable: true,
    machine: {
      name: 'crowpc',
      os: 'windows',
      version: '0.1.0',
      units: [],
      game_mode: { role: 'detector', state, source, detector: 'crowpc', paused: [] }
    }
  }
  return { machines: [fleet.machines[0], crowpc] }
}

test('game mode commands post to the detecting machine and say what happened', async () => {
  const posts: unknown[] = []
  let current = gameFleet('off')
  globalThis.fetch = (async (input: string | URL, init?: RequestInit) => {
    const url = String(input)
    if (url === 'http://127.0.0.1:7307/api/v1/fleet') {
      return new Response(JSON.stringify(current), { status: 200 })
    }
    if (url === 'https://crowpc.tailnet.ts.net/api/v1/game-mode' && init?.method === 'POST') {
      const body = JSON.parse(String(init.body)) as { mode: string }
      posts.push(body)
      const state = body.mode === 'auto' ? 'off' : body.mode
      const source = body.mode === 'auto' ? 'auto' : 'manual'
      current = gameFleet(state as 'on' | 'off', source)
      const g = current.machines[1].machine?.game_mode
      return new Response(JSON.stringify({ ...g, paused: state === 'on' ? [{ kind: 'end_task', unit: 'Batch job' }] : [] }), { status: 200 })
    }
    throw new TypeError('fetch failed', { cause: new Error(`unexpected ${init?.method ?? 'GET'} ${url}`) })
  }) as typeof fetch
  const worker = await mountWorker(main, { host: mockHost({ settings: { seedUrl: 'http://127.0.0.1:7307' } }) })
  const on = await worker.command('treile.gameMode.toggle')
  assert.equal(on, 'Game mode on (by hand until set to automatic), 1 paused on crowpc.')
  const off = await worker.command('treile.gameMode.toggle')
  assert.match(String(off), /^Game mode off \(by hand/)
  const auto = await worker.command('treile.gameMode.auto')
  assert.match(String(auto), /^Game mode off \(automatic\)/)
  assert.deepEqual(posts, [{ mode: 'on' }, { mode: 'off' }, { mode: 'auto' }])
  await worker.deactivate()
})

test('game mode commands explain when the detecting machine cannot be reached', async () => {
  const unreachable = {
    machines: [
      {
        ...fleet.machines[0],
        machine: {
          ...fleet.machines[0].machine!,
          game_mode: { role: 'peer', state: 'off', source: 'auto', detector: 'crowpc', paused: [] }
        }
      },
      { name: 'crowpc', url: 'https://crowpc.tailnet.ts.net', reachable: false, error: 'timed out' }
    ]
  }
  agent({ 'http://127.0.0.1:7307/api/v1/fleet': [200, unreachable] })
  const worker = await mountWorker(main, { host: mockHost({ settings: { seedUrl: 'http://127.0.0.1:7307' } }) })
  await assert.rejects(worker.command('treile.gameMode.toggle'), /decided on crowpc, which is not reachable/)
  agent({ 'http://127.0.0.1:7307/api/v1/fleet': [200, fleet] })
  await assert.rejects(worker.command('treile.gameMode.auto'), /No machine in the fleet has game mode/)
  await worker.deactivate()
})

test('a restarted worker polls before refusing a machine an open panel still shows', async () => {
  const asked = agent({
    'http://127.0.0.1:7307/api/v1/fleet': [200, fleet],
    'http://127.0.0.1:7307/api/v1/units/scraper-merge.service/logs?lines=60': [200, { unit: 'scraper-merge.service', lines: logLines }]
  })
  const worker = await mountWorker(main, { host: mockHost({ settings: { seedUrl: 'http://127.0.0.1:7307' } }) })
  // No fleet.get first: the panel kept its fleet from before the worker restarted.
  const logs = await worker.request('unit.logs', { machine: 'crowpc-dev', unit: 'scraper-merge.service', lines: 60 })
  assert.equal(logs.lines.length, 2)
  assert.ok(asked.includes('http://127.0.0.1:7307/api/v1/fleet'), asked.join(', '))
  await worker.deactivate()
})
