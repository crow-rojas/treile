// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

// `orca plugin test plugin` runs this in Node with Orca's own runtime and checks.
import { assert, hostError, mockHost, mount, test } from 'orca/testing'
import { crowpcDev, demoFleet, demoLog } from './fixtures'
import * as panel from './panel'

const SEED = 'https://crowpc-dev.tailnet.ts.net'

function view(machines: TreileFleetEntry[], error: string | null = null): TreileFleetView {
  return { seedUrl: SEED, fetchedAt: Date.now(), error, machines }
}

const summary = (v: { summary(): string[] }) => v.summary().join('\n')

test('asks for an agent URL when none is set', async () => {
  const host = mockHost({ requests: { 'fleet.get': { seedUrl: null, fetchedAt: null, error: null, machines: [] } } })
  const v = await mount(panel, { host })
  assert.ok(v.find({ label: 'Connect an agent' }), summary(v))
  assert.deepEqual(v.errors, [])
  assert.deepEqual(v.warnings, [])
  await v.unmount()
})

test('one machine opens straight on it, problems first, a service and its timer as one row', async () => {
  const host = mockHost({ requests: { 'fleet.get': view([demoFleet[0]]) } })
  const v = await mount(panel, { host })
  assert.ok(v.find({ text: '1 failed · 1 overdue' }), summary(v))
  const attention = v.find({ type: 'List', label: 'Needs attention' })
  assert.ok(attention, summary(v))
  assert.match(attention.text, /^scraper-merge failed: exit-code .*scraper-export overdue/)
  assert.equal(v.find({ text: '‹ Fleet' }), null, 'no back button with one machine')
  assert.ok(v.find({ label: 'Idle · 0' }) === null)
  assert.deepEqual(v.errors, [])
  assert.deepEqual(v.warnings, [])
  await v.unmount()
})

test('fleet overview, drill into a machine and a unit, read its log, and come back', async () => {
  const asked: unknown[] = []
  const host = mockHost({
    requests: {
      'fleet.get': view(demoFleet),
      'unit.logs': (input) => {
        asked.push(input)
        return { unit: input.unit, lines: demoLog }
      }
    }
  })
  const v = await mount(panel, { host })
  const machines = v.find({ type: 'List', label: 'Machines' })
  assert.ok(machines, summary(v))
  assert.match(machines.text, /crowpc-dev.*1 failed · 1 overdue.*crowpc.*all ok.*mac.*unreachable: connection refused/s)
  assert.ok(v.find({ text: '3 machines · 1 unreachable · 2 need attention' }), summary(v))

  await v.press({ label: 'crowpc-dev' })
  assert.ok(v.find({ text: '‹ Fleet' }), summary(v))
  await v.press({ label: 'scraper-merge' })
  assert.deepEqual(asked, [{ machine: 'crowpc-dev', unit: 'scraper-merge.service', lines: 60 }])
  const code = v.find({ type: 'CodeView' })
  assert.ok(code, summary(v))
  assert.match(String(code.props.code), /ERR python3: merge failed: no input for site-a/)
  assert.ok(v.find({ text: 'Restart' }), 'the service is controllable')

  await v.press({ text: 'Show 400 lines' })
  assert.deepEqual(asked.at(-1), { machine: 'crowpc-dev', unit: 'scraper-merge.service', lines: 400 })

  await v.press({ text: '‹ crowpc-dev' })
  await v.press({ text: '‹ Fleet' })
  assert.ok(v.find({ type: 'List', label: 'Machines' }))
  assert.deepEqual(v.errors, [])
  assert.deepEqual(v.warnings, [])
  assert.deepEqual(v.refusals, [])
  await v.unmount()
})

test('restart from the unit detail restarts the service of the row', async () => {
  const restarted: unknown[] = []
  const host = mockHost({
    requests: {
      'fleet.get': view([demoFleet[0]]),
      'unit.logs': { unit: 'x', lines: [] },
      'unit.restart': (input) => {
        restarted.push(input)
        return { unit: input.unit, action: 'restart', job: '/job/1', result: 'done' }
      }
    }
  })
  const v = await mount(panel, { host })
  await v.press({ label: 'scraper-merge' })
  await v.press({ text: 'Restart' })
  assert.deepEqual(restarted, [{ machine: 'crowpc-dev', unit: 'scraper-merge.service' }])
  assert.ok(v.find({ text: 'Restarted scraper-merge.service.' }), summary(v))
  await v.unmount()
})

test('an unreachable machine, a failed poll, and a log that cannot be read', async () => {
  const host = mockHost({
    requests: {
      'fleet.get': view(demoFleet, 'HTTP 403: not an allowed Tailscale login'),
      'unit.logs': () => {
        throw hostError('unavailable', 'HTTP 404: no such unit')
      }
    }
  })
  const v = await mount(panel, { host })
  assert.match(summary(v), /The agent does not answer/)
  await v.press({ label: 'mac' })
  assert.match(summary(v), /No answer from its agent/)
  await v.press({ text: '‹ Fleet' })
  await v.press({ label: 'crowpc-dev' })
  await v.press({ label: 'scraper-export' })
  assert.match(summary(v), /Cannot read the log/)
  assert.deepEqual(v.errors, [])
  await v.unmount()
})

test('follows fleet.changed', async () => {
  const host = mockHost({ requests: { 'fleet.get': view([crowpcDev]) } })
  const v = await mount(panel, { host })
  assert.ok(v.find({ text: '1 failed' }), summary(v))
  await v.post('fleet.changed', view(demoFleet))
  assert.ok(v.find({ type: 'List', label: 'Machines' }), summary(v))
  await v.unmount()
})

test('shortError', () => {
  assert.equal(panel.shortError('cannot connect: client error (Connect): tcp connect error: Connection refused (os error 111)'), 'unreachable: connection refused')
  assert.equal(panel.shortError('no answer within 2000 ms'), 'unreachable: no answer')
  assert.equal(panel.shortError(undefined), 'unreachable')
})

test('restartOutcome', () => {
  assert.equal(panel.restartOutcome({ unit: 'a.service', action: 'restart', job: 'j' }), 'Restart of a.service queued; still running.')
  assert.equal(panel.restartOutcome({ unit: 'a.service', action: 'restart', job: 'j', result: 'failed' }), 'Restart of a.service ended: failed.')
})
