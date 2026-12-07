// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

// The panel's view model (src/model.ts): rows, statuses, summaries, log lines.
import { assert, test } from 'orca/testing'
import { demoFleet, demoLog, unit } from './fixtures'
import { formatLogs, logUnit, machineFacts, rows, summary } from './model'

const now = Date.now()

test('a service and its timer are one row; problems first, then running, scheduled, idle', () => {
  const rs = rows(demoFleet[0].machine!.units, now)
  assert.deepEqual(
    rs.map((r) => `${r.status}:${r.label}`),
    [
      'failed:scraper-merge',
      'overdue:scraper-export',
      'running:ci-runner-run@987deadd… (user)',
      'running:docker',
      'running:orca-serve',
      'running:scraper-dashboard',
      'running:scraper-site-a',
      'scheduled:ci-runner (user)',
      'scheduled:healthcheck-dev'
    ]
  )
  const merge = rs[0]
  assert.equal(merge.service?.name, 'scraper-merge.service')
  assert.equal(merge.timer?.name, 'scraper-merge.timer')
  assert.equal(logUnit(merge)?.name, 'scraper-merge.service', 'the detail shows what ran')
})

test('a lone inactive service is idle; tasks are rows of their own', () => {
  const rs = rows([unit('a.service', { active_state: 'inactive', sub_state: 'dead' })], now)
  assert.equal(rs[0].status, 'idle')
  const tasks = rows(demoFleet[1].machine!.units, now)
  assert.deepEqual(tasks.map((r) => `${r.status}:${r.label}`), ['running:Batch job', 'scheduled:Healthcheck crowpc'])
  assert.equal(logUnit(tasks[0]), undefined, 'tasks have no journal')
})

test('machine summaries', () => {
  assert.deepEqual(summary(demoFleet[0], now), { tone: 'danger', text: '1 failed · 1 overdue' })
  assert.deepEqual(summary(demoFleet[1], now), { tone: 'success', text: 'all ok' })
  assert.deepEqual(summary(demoFleet[2], now), { tone: 'danger', text: 'unreachable' })
  assert.equal(machineFacts(demoFleet[0].machine!), 'linux · 14 units · CPU 12 % · memory 45 %')
})

test('log lines: short local times and level tags', () => {
  const text = formatLogs(demoLog, now)
  const lines = text.split('\n')
  assert.equal(lines.length, 5)
  const today = formatLogs([{ ...demoLog[0], time_usec: now * 1000 }], now)
  assert.match(today, /^\d\d:\d\d:\d\d systemd: Starting scraper-merge/)
  assert.match(lines[2], / WARN python3: source site-b-new/)
  assert.match(lines[3], / ERR python3: merge failed/)
  const old = formatLogs([{ ...demoLog[0], time_usec: Date.UTC(2026, 0, 2, 3, 4) * 1000 }], now)
  assert.match(old, /^Jan 2 \d\d:04 /)
  const long = Array.from({ length: 2000 }, (_, i) => ({ ...demoLog[1], message: `${i} ${'x'.repeat(60)}` }))
  const capped = formatLogs(long, now)
  assert.ok(capped.length <= 64 * 1024 && capped.endsWith('x'.repeat(60)))
})
