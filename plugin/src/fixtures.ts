// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

// Agent answers shaped like crowpc-dev's (unit names from docs/spec.md §4), for tests and checks.
import './protocol'

// Relative to the real clock: the worker judges timers against Date.now().
const NOW_USEC = Date.now() * 1000

export function unit(name: string, extra: Partial<TreileUnit> = {}): TreileUnit {
  return {
    name,
    manager: name.startsWith('user:') ? 'user' : 'system',
    description: name,
    load_state: 'loaded',
    active_state: 'active',
    sub_state: name.endsWith('.timer') ? 'waiting' : 'running',
    result: 'success',
    controllable: name.startsWith('scraper-'),
    failed: false,
    ...extra
  }
}

export const crowpcDev: TreileFleetEntry = {
  name: 'crowpc-dev',
  url: 'https://crowpc-dev.tailnet.ts.net',
  reachable: true,
  machine: {
    name: 'crowpc-dev',
    os: 'linux',
    version: '0.0.0',
    units: [
      unit('scraper-site-a.timer', { next_elapse_usec: NOW_USEC + 600e6, last_trigger_usec: NOW_USEC - 3000e6 }),
      unit('scraper-merge.service', {
        active_state: 'failed',
        sub_state: 'failed',
        result: 'exit-code',
        exec_main_status: 1,
        failed: true
      }),
      unit('orca-serve.service'),
      unit('user:ci-runner.timer', { next_elapse_usec: NOW_USEC + 60e6 })
    ]
  }
}

export const fleet = { machines: [crowpcDev] }

export const logLines: TreileLogLine[] = [
  { time_usec: NOW_USEC, priority: 6, identifier: 'python3', pid: 4242, message: 'page 1/20: 48 listings', cursor: 's=1' },
  { time_usec: NOW_USEC + 1e6, priority: 3, identifier: 'python3', pid: 4242, message: 'merge failed: no input', cursor: 's=2' }
]

/** A fuller fleet for the panel tests, checks and screenshots: crowpc-dev (WSL) with a failed
 *  service, an overdue timer and idle services; crowpc (Windows) with scheduled tasks; and a
 *  Mac whose agent does not answer. */
export const demoFleet: TreileFleetEntry[] = [
  {
    name: 'crowpc-dev',
    url: 'https://crowpc-dev.tailnet.ts.net',
    reachable: true,
    machine: {
      name: 'crowpc-dev',
      os: 'linux',
      version: '0.1.0',
      metrics: { cpu_percent: 12.4, cpus: 16, memory_total_bytes: 32e9, memory_used_bytes: 14.4e9, uptime_secs: 86400 },
      units: [
        unit('scraper-merge.service', {
          active_state: 'failed',
          sub_state: 'failed',
          result: 'exit-code',
          failed: true,
          description: 'Merge the scraped listings',
          active_enter_usec: NOW_USEC - 1500e6
        }),
        unit('scraper-merge.timer', { next_elapse_usec: NOW_USEC + 3300e6, last_trigger_usec: NOW_USEC - 300e6 }),
        unit('scraper-export.service', { active_state: 'inactive', sub_state: 'dead' }),
        unit('scraper-export.timer', { next_elapse_usec: NOW_USEC - 1200e6, last_trigger_usec: NOW_USEC - 87600e6 }),
        unit('scraper-site-a.service', {
          description: 'One Site A search session',
          active_enter_usec: NOW_USEC - 240e6
        }),
        unit('scraper-site-a.timer', { next_elapse_usec: NOW_USEC + 2580e6, last_trigger_usec: NOW_USEC - 240e6 }),
        unit('scraper-dashboard.service', { active_enter_usec: NOW_USEC - 86000e6 }),
        unit('orca-serve.service', { controllable: false, active_enter_usec: NOW_USEC - 86000e6 }),
        unit('docker.service', { controllable: false, active_enter_usec: NOW_USEC - 86300e6 }),
        unit('healthcheck-dev.service', { active_state: 'inactive', sub_state: 'dead', controllable: false }),
        unit('healthcheck-dev.timer', { next_elapse_usec: NOW_USEC + 120e6, last_trigger_usec: NOW_USEC - 180e6, controllable: false }),
        unit('user:ci-runner.service', { active_state: 'inactive', sub_state: 'dead', controllable: false, active_enter_usec: NOW_USEC - 900e6 }),
        unit('user:ci-runner.timer', { next_elapse_usec: NOW_USEC + 45e6, last_trigger_usec: NOW_USEC - 15e6 }),
        unit('user:ci-runner-run@987deadd2ad0c5a3237fe343bc3085851c947b25.service', {
          controllable: false,
          active_enter_usec: NOW_USEC - 95e6
        })
      ]
    }
  },
  {
    name: 'crowpc',
    url: 'https://crowpc.tailnet.ts.net',
    reachable: true,
    machine: {
      name: 'crowpc',
      os: 'windows',
      version: '0.1.0',
      units: [
        unit('Batch job', { manager: 'task', active_state: 'active', sub_state: 'running', controllable: true }),
        unit('Healthcheck crowpc', {
          manager: 'task',
          active_state: 'inactive',
          sub_state: 'ready',
          controllable: false,
          next_elapse_usec: NOW_USEC + 600e6,
          last_trigger_usec: NOW_USEC - 300e6
        })
      ]
    }
  },
  { name: 'mac', url: 'https://mac.tailnet.ts.net', reachable: false, error: 'connection refused' }
]

export const demoLog: TreileLogLine[] = [
  { time_usec: NOW_USEC - 1500e6, priority: 6, identifier: 'systemd', message: 'Starting scraper-merge.service - Merge the scraped listings...', cursor: 's=1' },
  { time_usec: NOW_USEC - 1499e6, priority: 6, identifier: 'python3', message: 'loading 8 sources from /var/lib/scraper', cursor: 's=2' },
  { time_usec: NOW_USEC - 1490e6, priority: 4, identifier: 'python3', message: 'source site-b-new is 26 h old', cursor: 's=3' },
  { time_usec: NOW_USEC - 1480e6, priority: 3, identifier: 'python3', message: 'merge failed: no input for site-a', cursor: 's=4' },
  { time_usec: NOW_USEC - 1479e6, priority: 6, identifier: 'systemd', message: 'scraper-merge.service: Main process exited, code=exited, status=1/FAILURE', cursor: 's=5' }
]
