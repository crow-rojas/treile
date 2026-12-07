# Treile: implementation plan

Ordered by dependency and risk, no dates. Each task ships on its own: it merges to `main` with
green CI and leaves the project usable at that level. The design is in [spec.md](spec.md); section
references (§) point there. "Test" says how the task proves itself; Rust unit tests run in CI on
every target, while anything that needs a real desktop, systemd or Tailscale is checked by hand on
the worked-example fleet (crowpc, crowpc-dev, the Mac) and the result noted in the pull request.

## Repository layout (created by task 0, filled in by the rest)

```
Cargo.toml                 workspace
crates/
  treile-core/             config (fleet.toml), API types (serde), unit allowlist, no OS code
  treile-linux/            systemd over zbus, journal, X11/KWin window backends
  treile-windows/          virtual desktops, window placement, game detection, scheduled tasks
  treile-macos/            metrics only at first (§ Non-goals)
  treile/                  the binary: `treile agent`, `treile mcp`, `treile check`
                           axum server, MCP, phone page, peer client
plugin/                    the Orca plugin (orca-plugin.json, worker/, src/ panel)
web/                       the phone page (one HTML file, embedded with include_str!)
examples/fleet.toml        the worked example (§ Config)
docs/                      spec.md, plan.md, credits
.github/workflows/         ci.yml, release.yml
```

OS crates compile only on their target (`[target.'cfg(...)'.dependencies]`), so `cargo test` on
Linux never builds windows-rs.

## 0. Skeleton and CI

- Cargo workspace with the crates above as empty libs and the `treile` binary printing its
  version; `rust-toolchain.toml` pinning stable; MIT headers; `CREDITS.md` started.
- `.github/workflows/ci.yml`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test` and `cargo build --release` on `ubuntu-latest`, `windows-latest` and
  `macos-latest` (native targets; no cross-compiling).
- `plugin/orca-plugin.json`: a placeholder `declarative` manifest with no contributions (declarative
  plugins must not set `pluginApi`), so a Linux CI job can run `bin/orca-ide plugin validate plugin`
  from the pinned `orca-server-linux-x64.tar.gz` (v1.4.282, SHA-256 pinned in the workflow) from day
  one. Verified 2026-12-02: that CLI validates with its bundled Node in an empty environment.
  `plugin test` exits 1 when a folder has no `*.test.ts(x)`, so it joins CI in task 3 (which also
  moves the job to the desktop `.deb`'s CLI, see there).
- Exit: CI green on all three OSes with an empty workspace.
- Test: the workflow itself.

## 1. fleet.toml and `treile check`

- `treile-core::config`: serde structs for §4, `deny_unknown_fields`, defaults, validation
  (unknown machine in `peers` or `detect_on`, a `user:` unit without `systemd.user`, a section that
  does not fit the machine's `os`, a window rule with no matcher, an invalid `title` regex).
- `treile check [--config <path>] [--machine <name>]` loads the file, prints the resolved section
  for this machine (picked by `--machine`, else by host name among the machines of the running OS,
  spec §4) and exits non-zero on errors. Added while building it: an optional per-machine
  `hostname`, because a WSL distro reports the Windows computer name.
- `examples/fleet.toml` is the crowpc/crowpc-dev/mac example from the spec (a test keeps the two
  equal); CI runs `treile check --machine <m>` on it for every machine, on every OS.
- Exit: the example parses; every validation rule has a failing fixture.
- Test: unit tests with fixtures in `crates/treile-core/tests/`.

## 2. Thinnest slice: Linux/WSL agent serves units and journal

The highest-value, lowest-risk path end to end: one machine, read-only.

- `treile-linux::systemd`: `zbus_systemd` proxies (`systemd1`, `zbus-async-tokio`) for the system
  manager and, through a `systemd-stdio-bridge` running as `systemd.user`, the user manager (§6;
  root cannot open the user bus directly). `ListUnitsByPatterns` for the `watch` globs; properties
  ActiveState, SubState, Result, ExecMainStatus, `NextElapseUSecRealtime`/`LastTriggerUSec` for
  timers. Read per request, cached 2 s; no push yet.
- `treile-linux::journal`: `journalctl -q -o json --unit=<u> -n N` (system units) or
  `journalctl -q -o json _SYSTEMD_USER_UNIT=<u> _UID=<uid> -n N` (`user:` units; root's
  `--user-unit` finds nothing, §6), spawned with a fixed argv (no shell), parsed line by line
  (Cockpit's approach, §14). Units outside `watch` are refused before spawning.
- `treile` binary: `treile agent` with axum on the two listeners of §10 (tailnet: Unix socket
  `/run/treile/tailnet.sock`, root-only; local: `127.0.0.1:7307`, read-only); `GET /api/v1/health`,
  `GET /api/v1/machine`, `GET /api/v1/fleet` (only itself until task 4),
  `GET /api/v1/units/{unit}/logs?lines=`; the identity middleware on the tailnet listener
  requiring `Tailscale-User-Login` in `[auth].allow`; the `Host` check on both.
- Install doc: a systemd system unit (`RuntimeDirectory=treile`) and
  `sudo tailscale serve --bg unix:/run/treile/tailnet.sock` (syntax from `tailscale serve --help`,
  1.104). Done as `docs/install-linux.md` and `packaging/linux/treile.service`.
- Built 2026-12-02. The tailnet socket lives in `$RUNTIME_DIRECTORY` (set by systemd), else
  `/run/treile`, so it can be run by hand for testing with no other change. Checked by hand on
  crowpc-dev running as the user (not root): every watched unit listed, including the `user:`
  units through the bridge; log reads for `scraper-site-a.service` and `user:ci-runner.service`;
  421 for `Host: evil.example`, 403 for a foreign `Origin`, 404 for `POST .../restart` on the local
  port; on the socket, 403 without a login, 200 with an allowed one, 421 with a wrong `Host`. Still
  needs the owner's approval because it changes the machine: installing the unit (root, so the
  `setpriv` bridge path and the 0600 socket against a normal user get checked) and
  `tailscale serve` for the curl from the Mac.
- Exit: on crowpc-dev, `curl https://crowpc-dev.<tailnet>.ts.net/api/v1/machine` from the Mac
  lists the `scraper-*` timers and services, `ci-runner` (user), `orca-serve`, `docker`,
  `healthcheck-dev`; a log request returns the last lines of `scraper-site-a.service` and of
  the user unit `ci-runner.service`. As the unprivileged user, connecting to the tailnet socket
  fails; the local port answers reads, has no mutation route, and refuses `Host: evil.example`.
- Test: unit tests for the allowlist, the journal argv builder, journal JSON parsing (captured
  fixtures), the identity and `Host` middleware (axum `oneshot` with and without headers); manual
  check above, including the user-manager bridge (if `systemd-stdio-bridge` cannot be wired into
  zbus, a forked child that drops to the user's uid, and the PR says so).

## 3. Orca plugin: the sidebar panel

- Start from `orca plugin create plugin --template worker-panel` (Orca 1.4.282), which already
  passes `validate` and ships `orca/testing` examples. Seen 2026-12-02 on crowpc-dev: the headless
  orca-server 1.4.287 install writes the template but fails on the typings step (`ENOENT ...
  resources/plugins/declarative/orca.d.ts`); run it from the desktop Orca or add the typings with
  `orca plugin types`. It replaces task 0's placeholder manifest.
- `plugin/orca-plugin.json`: `execution: "trusted-worker"`, `engines.orca: ">=1.4.247"` (TS
  entries, settings and `plugin.request` need 1.4.246; `Tabs`, `Table`, `CodeView`, `Callout` are
  components catalog 2, since 1.4.247), `pluginApi: 1`, `main: worker/main.ts`, one components
  panel, settings (`seedUrl`, `pollSeconds`), capability `settings:own` only. Each later task adds
  the access it uses and raises `engines.orca` to the newest `Since` (spec §12); nothing is
  released before task 12, so this costs no user a second approval.
- Worker: fetch `GET /api/v1/fleet` from `seedUrl` (task 2 serves only itself; the fleet fan-out
  lands in task 4, so here the worker accepts a one-machine answer), answer the panel's
  `fleet.get`, `fleet.refresh`, `unit.logs` requests, post `fleet.changed`. Logs of the answering
  machine (first in `/fleet`) go to `seedUrl`, peers' to their own `url`. It keeps nothing it cannot rebuild
  from one poll (workers may be stopped at any time).
- Panel (`src/panel.tsx`, `ui: "components"`): Tabs per machine, a `Table` of units (state badge,
  last run, next run), a `CodeView` with the selected unit's last 200 log lines, an empty state
  when `seedUrl` is unset.
- Exit: `orca plugin dev watch plugin --check` loads it (approve with the printed `--approve`);
  `orca plugin shot` shows the crowpc-dev units; `orca plugin test plugin` passes.
- Test: `orca/testing` `mountWorker` with a stubbed `fetch`, a `.check.ts` scenario for the panel
  (empty, one machine, a failed unit).
- CI: the Linux plugin job runs `plugin validate`, `plugin test` and `plugin check`. Found
  2026-12-02: the headless `orca-server-linux-x64.tar.gz` has no plugin test runtime
  (`plugin test` fails with `ERR_MODULE_NOT_FOUND .../resources/plugins/declarative/orca-test-register.mjs`)
  nor the typings, so the job unpacks the desktop `orca-ide_<v>_amd64.deb` with `dpkg-deb -x`
  (nothing installed) and runs `opt/Orca/resources/bin/orca-ide`, Electron in Node mode, which
  runs all three headless (verified on crowpc-dev with an empty environment).
- Built 2026-12-02: validate, test (10 tests) and check (3 scenarios) pass headless; tsc is clean
  against `orca plugin types`; `src/live.test.tsx` (runs with `TREILE_LIVE_URL`) passed against
  the task 2 agent run by hand on crowpc-dev: 22 units, logs of `user:ci-runner.service` through the
  worker into the panel. `dev watch` and `shot` need the desktop app: they run on the Mac once the
  agent is published (steps in `plugin/README.md`).

The first slice ends here: one Linux machine, its units and logs, in an Orca panel.

## 4. Fleet fan-out and metrics (read-only)

- Peer client in the agent: `GET /api/v1/fleet` returns this machine plus each peer's
  `/api/v1/machine` fetched in parallel with a 2 s timeout, marking unreachable peers.
- Metrics: `sysinfo` CPU, memory, disk, uptime, load (not on Windows); Docker container list over
  the Docker socket with `bollard` (§6; read-only).
- Exit: the panel shows every reachable machine from one seed URL, and a stopped peer shows as
  unreachable within one poll.
- Test: an integration test that runs two agents on temp sockets with a test identity header and
  checks the fan-out and a dead peer.
- Built 2026-12-02. `/machine` gains `metrics` (sysinfo; pseudo file systems and WSL's repeated
  bind mounts of one disk are dropped) and `containers` (bollard, `all=1`, with health); a Docker
  error goes to `errors` and `health.backends.docker`, and never fails the answer. `/fleet` asks
  each peer's `/api/v1/machine` over its `url` with reqwest (rustls, no redirects, no proxy), all
  at once, 2 s per peer, and adds `latency_ms`; a peer that answers as another machine name is
  marked unreachable (a wrong `url` or `--machine`). Peers are asked for `/machine`, not `/fleet`,
  so fan-out is one hop. The peer's `[auth].allow` must hold the login that owns the calling
  device, since `tailscale serve` stamps that identity (D3). Added while building it: the agent
  now also runs on macOS and Windows with metrics and the fleet only (no units yet), its tailnet
  listener on `127.0.0.1:<port+1>` (spec §10, Q5). The test runs agents in-process on temp Unix
  sockets with a test `Tailscale-User-Login` (a live peer, one with no socket, one that never
  answers, one that refuses the login, one stopped between two polls). Checked by hand on
  crowpc-dev (as the user, ports 17307/17317, sockets under `/run/user/1000`): two agents see each
  other, Docker lists the worktree Postgres containers with health, stopping one agent turns it
  unreachable on the next request, an unresolvable host times out at 2 s and the answer still
  comes. Not checked: peers over real `tailscale serve` URLs (needs the serve setup of task 2) and
  the panel showing the fan-out (task 3).

## 5. Control: start, stop, restart

- `POST /api/v1/units/{unit}/{start,stop,restart}` on the tailnet listener only, for units that
  match both `control` and `watch` (§4, §10); every call logged with the Tailscale login.
- Panel: a Restart button on controllable units, calling the worker's `unit.restart` handler.
- Exit: Restart on an allowed unit works from the panel; one outside `control` gets 403; the local
  listener has no such route.
- Test: unit tests for the allowlist on every mutating route and for the local listener having
  none.
- Built 2026-12-02. The answer waits up to 5 s for the job's `JobRemoved`, which systemd sends to
  the job's creator without `Subscribe`. Added while building it: mutating requests on the tailnet
  listener refuse a foreign `Origin` or a cross-site `Sec-Fetch-Site` (spec §5, CSRF through
  serve), and a polkit refusal is 403 with systemd's reason. The worker posts to the machine's own
  `url`, never the seed (which may be the read-only loopback listener). Checked by hand on
  crowpc-dev, running the agent as the user with transient user units
  (`systemd-run --user --unit=treile-test-*`, removed after) over the tailnet socket with a test
  login: restart answered `done` in 30 ms with a new main PID; stop of a service and of a timer
  worked; a watched unit outside `control` got 403; a foreign `Origin` 403; the local port 404.
  Plugin: `orca plugin test` (24 tests), `check` and `validate` pass with the 1.4.282 desktop
  CLI; tsc is clean. Not checked: Restart from the panel on the Mac against a published agent (needs
  task 2's install and serve); system units need the agent to run as root.

## 6. Status bar and notifications

- `contributes.statusBarItems`: one item, `Fleet`, whose `command` is `treile.refresh`; the worker
  (kept running because the plugin has `main` and status bar items) sets `tone` success/warning/
  danger from the fleet: danger when a watched unit is `failed` or a machine is unreachable,
  warning when a timer missed its last run or game mode is on, success otherwise. Tooltip lists
  the reasons. Adds `treile.refresh`, `notifications:show`, `storage:own`; `engines.orca` ≥ 1.4.248.
- `notifications.show` once per transition to failed/unreachable, with a cooldown kept in
  `storage`.
- Exit: stopping a watched unit on crowpc-dev turns the item red and shows one notification.
- Test: `mountWorker` tests for the traffic-light reducer and the notification cooldown.
- Built 2026-12-02 (`worker/health.ts`). Rules as written: "missed its last run" means an active
  timer more than 5 minutes past `next_elapse_usec`. Partial data (`errors` from an agent) counts
  as a warning too. An unreachable seed agent is red without re-judging the stale machines. All the
  problems that turn red in one poll share one notification. The cooldown is one hour per problem
  key, kept in `storage` as `alerts`, and written before notifying so a worker restart cannot
  notify twice. The item is only updated when it changes. The worker also polls once at
  activation, since status bar items start it with the plugin. Tests: the pure rules, plus
  `mountWorker` checking the `statusBar.update` and `notifications.show` calls. Live against the
  agent run by hand on crowpc-dev, it went red with one notification for the example's two
  placeholder peers. The exit check on the Mac needs the agent installed and a watched unit
  stopped, both machine changes for the CTO (`plugin/README.md`).

## 7. Windows agent: services, tasks and window rules (top risk)

Window placement is the riskiest part (undocumented COM, §15); it comes before game mode
because game mode reuses the Windows agent's process model.

- Process model (§7): `treile agent` runs in the owner's interactive session, started by a
  scheduled task "At log on" of that user (not a Windows service: session 0 sees no desktops or
  windows). Tailscale for Windows serves it.
- `treile-windows::tasks`: Task Scheduler COM (`ITaskService`) for the tasks listed in `watch`
  (state, last run, last result, next run); `run`/`end` only for tasks in `control`.
- `treile-windows::desktops`: one trait `VirtualDesktops { count, current, window_desktop,
  move_window }` with two impls: `winvd` (undocumented `IVirtualDesktopManagerInternal`, all
  features: `get_desktop_count`, `get_current_desktop`, `get_desktop_by_window`,
  `move_window_to_desktop`) and the documented `IVirtualDesktopManager` (read
  `GetWindowDesktopId` only). On
  start the agent probes `winvd`; if the build is unsupported it falls back to read-only
  (and the next step is a VD.ahk-style IID table keyed by build, spec §14), reports
  `window_rules: "degraded"` and keeps monitor placement working.
- `treile-windows::windows`: enumerate top-level windows, match rules (§8) by window
  title regex, executable and, if verified, per-window AppUserModelID; move to the rule's
  desktop and monitor with `SetWindowPos(..., SWP_NOACTIVATE | SWP_NOZORDER)`; never
  `SetForegroundWindow`. Triggered by `SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_NAMECHANGE)`
  plus a reconcile every 30 s.
- API: `GET /api/v1/windows` (windows, their desktop/monitor, the matching rule),
  `POST /api/v1/windows/apply` (run the rules now).
- Exit: on crowpc (build 26300), «Agents» and «Extraction» Chrome windows land on desktop 2 when
  opened from desktop 1 and the foreground window does not change; if `winvd` fails on 26300 the
  agent says `degraded` instead of crashing and the panel shows it.
- Test: rule matching is pure and unit-tested; a manual script on crowpc logs the foreground
  window before and after each move. Record the result of the 26300 probe and of the
  AppUserModelID check (spec §8) in the PR.
- Built 2026-12-02 as code only (`crates/treile-windows`), with nothing run on crowpc's Windows
  side. Scheduled tasks are listed among the units as `manager: "task"`, so the panel, status bar
  and MCP show them; run and end go through `POST /api/v1/tasks/{task}/{run,end}`. Window rules
  use the shared engine (`treile-core::windows`). winvd is used only after
  `treile desktops-probe` succeeded in a child process, so a crash on an unknown build (26300) is
  the child's, and the agent says `virtual_desktops: degraded`. The documented
  `IVirtualDesktopManager` gives a desktop GUID with no index, so the fallback is read-only with
  desktops unknown rather than a second implementation. `rect = "maximized"` fills the work area,
  because `SW_MAXIMIZE` activates. Passes run on WinEvent show/name-change (300 ms debounce) and
  every 30 s. CI on `windows-latest`: a throwaway window is listed, placed and found where the
  rule says, with the foreground unchanged; a throwaway scheduled task (GitHub Actions only) is
  read, run (`exit-code 3`, failed), ended and deleted; and the desktop probe answers or fails
  without hanging. The AppUserModelID check was done on 2026-12-03 (rules match `aumid`, spec §8). Left: the live
  check on crowpc with the CTO (`docs/install-windows.md`).
- Added 2026-12-02: `treile displays` (Windows and X11) lists displays as the OS numbers them, and
  refuses from session 0 / a hidden window station instead of printing the fake 1024x768; the
  agent warns and runs window rules degraded there. The "owner's session, no window" pattern
  (Interactive scheduled task + `conhost --headless`) is documented as the only way Treile starts
  things on Windows, verified on crowpc by a one-shot display probe.

## 8. Game mode

- Detection on Windows (§9): `SHQueryUserNotificationState` in
  {`QUNS_RUNNING_D3D_FULL_SCREEN`, `QUNS_BUSY`} for 10 s, or the foreground window's executable
  in `[game_mode].games`, or a manual toggle; off after 60 s without any.
- Actions: on the Windows agent, end the scheduled tasks in `[game_mode].pause_tasks`; it then
  calls `POST /api/v1/game-mode` on each peer in `[machines.<x>.game_mode].peers`, whose Linux agent stops the
  timers in `pause_timers` and freezes the services in `freeze_units` (systemd `FreezeUnit`),
  remembering what it changed in a state file so `off` restores exactly that, after a crash too.
  The peer pause is a lease renewed every 60 s and released after 5 minutes of silence (spec §9).
- `GET /api/v1/game-mode`, `POST /api/v1/game-mode {on|off|auto}`; plugin commands
  `treile.gameMode.toggle` and `treile.gameMode.auto` call it (added here, not earlier, so no
  command exists that does nothing); the status bar shows warning.
- Exit: starting a full-screen game on crowpc pauses the `scraper-*` timers in WSL within 15 s,
  and quitting restores them; killing the WSL agent mid-game and restarting it restores too;
  killing the Windows agent mid-game restores the WSL timers within 5 minutes.
- Test: unit tests for the state machine (hysteresis, manual override wins), the lease and the
  restore state file; manual check above.

## 9. MCP server for agents

- `treile mcp` (stdio) and `POST /mcp` (streamable HTTP on loopback) with `rmcp`, read-only tools:
  `fleet_status`, `unit_status`, `unit_logs` (bounded lines), `game_mode`, `window_rules`.
- Plugin manifest adds `contributes.mcpServers: [{ "name": "treile", "url":
  "http://127.0.0.1:7307/mcp" }]` (D7), raising `engines.orca` to `>=1.4.276`.
- Exit: a Claude Code agent launched by Orca on crowpc-dev answers "is game mode on and which
  scraper timers failed today?" from the tools. If the plugin's server does not reach agents on
  the remote Orca server (spec Q4), the PR records that and the README documents adding it by hand.
- Test: rmcp in-process client tests per tool, and a request with a foreign `Origin` refused;
  manual check above.
- Built 2026-12-02 (`crates/treile/src/mcp.rs`) with three tools: `fleet_status`,
  `unit_status` (filter by `machine`, glob `pattern`, `failed_only`) and `unit_logs` (default 50
  lines, at most 500, each cut to 2000 characters). All carry `readOnlyHint`. `game_mode` and
  `window_rules` are fields of `fleet_status` that stay `null` ("unknown", not "off") until tasks
  7 and 8 add their tools. `/mcp` is on the loopback router only, behind the listener's
  `Host`/`Origin` guard (rmcp's own loopback `Host` check stays on), and reads the agent
  in-process. `treile mcp` (stdio) reads the local agent's `127.0.0.1:<port>` API; it takes the
  port from `--port`, else `[auth].port`, else 7307. A peer's logs come from that peer's serve URL,
  as the fan-out does. Checked by hand on crowpc-dev against the agent run as the user: stdio
  handshake, `tools/list`, the `scraper-*.timer` units with their last run, `fleet_status`, and
  `user:ci-runner.service` logs; over HTTP, `initialize` answered on `/mcp`, with 403 for a foreign
  `Origin`, 421 for a foreign `Host`, and 404 on the tailnet socket. The exit check, a Claude Code
  agent launched by Orca using the plugin's server, needs the agent installed and the plugin on the
  Mac: `plugin/README.md` has it, and the fallback of adding the server by hand (Q4).

## 10. Linux window backends

- `treile-linux::x11`: x11rb, EWMH `_NET_WM_DESKTOP` client message to the root window,
  `_NET_CLIENT_LIST` to enumerate, `WM_CLASS`/`_NET_WM_NAME` to match; no `_NET_ACTIVE_WINDOW`.
- `treile-linux::kwin`: load a generated KWin script over D-Bus (`org.kde.kwin.Scripting`) that
  moves matching windows to a desktop and output without activating them (Plasma 6).
- Backend picked from `[machines.x.windows].backend` (`auto` reads `XDG_CURRENT_DESKTOP`).
- Exit: on the office tower, the agent Chrome lands on desktop 2 without focus change.
- Test: rule matching shared with task 7; manual check per backend.
- Built 2026-12-02. The shared rule engine is `treile-core::windows` (first rule wins, all
  matchers must match, the active window is never in the plan; task 7 reuses it). The X11 backend
  is `treile-linux::x11`, KWin `treile-linux::kwin`, and the session and backend choice
  `treile-linux::desktop`. The agent runs a pass every 5 s and reports `window_rules` in health.
  Hyprland and Sway stay later, as spec §8 says. With no Linux desktop yet, X11 is tested on Xvfb
  with openbox: in CI (`x11` job) and, by hand on crowpc-dev, on a private Xvfb display unpacked
  in a scratch folder (never WSLg's `:0`). There the agent moved "Agents"/"Extraction" Chrome-like
  windows to desktop 2, left and right halves, with the active window and current desktop
  unchanged and no change on later passes. KWin is **UNVERIFIED** beyond its script running in
  Node against a mock KWin. The exit check stays on the office tower.

## 11. Phone page

- `web/index.html` (one file, no build), served at `/` by every agent: fleet traffic light,
  machines, failed units, game mode toggle; polls the same `/api/v1/fleet`.
- Exit: opens on the phone over Tailscale and toggles game mode.
- Test: a smoke test that `/` serves the embedded file; manual check on the phone.
- Built 2026-12-02 without the toggle's backend: game mode is plan task 8, so the page shows its
  card (On/Off/Auto, `POST /api/v1/game-mode {mode}`) only once the agent answers
  `GET /api/v1/game-mode`, and the exit's toggle waits for task 8. The page shows the traffic
  light with the plugin's rules (`plugin/worker/health.ts`), the problems behind it and each
  machine with CPU, memory and containers. Added while building it: a Content-Security-Policy that
  allows only the page's own inline style and script by SHA-256 and connections to its own origin
  (a test recomputes the hashes), `nosniff`, `no-referrer`, and values inserted with `textContent`
  only. Checked on crowpc-dev in headless Chrome at phone width (no window): the page ran under its
  CSP against two hand-run agents, with live and dead peers, and against a stub with the spec's
  game-mode shape, the card rendered "On (manual)". Not checked: the phone over Tailscale (needs
  task 2's serve setup).

## 12. Release and catalog listing

- `dist` (crate `cargo-dist`) for GitHub Releases with archives and shell/PowerShell installers for
  linux-x64, linux-arm64, windows-x64, macOS arm64/x64; `release.yml` generated by `dist init`.
- Plugin: tag `vX.Y.Z` with the same version in `orca-plugin.json`; add the `orca-plugin` repo
  topic; check `https://orca.dev/plugins/crow-rojas/treile`; `orca plugin release-entry plugin`
  for a community-catalog entry with `source.path: "plugin"` (whether the directory lists a
  plugin outside the repository root is spec Q10). Cover image and screenshots per the manifest
  limits.
- Exit: `orca plugin install crow-rojas/treile` on a clean Orca installs it; a release ships
  binaries for every target.
- Test: the plugin checks already in CI; installing from the tag on the Mac.
- Prepared 2026-12-02, not released: `dist-workspace.toml` (five targets on native runners,
  shell and PowerShell installers into `~/.local/bin`, `CREDITS.md` and `treile.service` in each
  archive, actions pinned by commit) and the generated `release.yml`; the workspace version is
  `0.1.0` like the plugin; `docs/release.md` is the checklist; `packaging/orca/catalog-entry.json`
  is the catalog entry without releases (they come from `orca plugin release-entry` at the tag).
  `dist plan --tag v0.1.0` lists every artifact; `dist build` of linux-x64 on crowpc-dev made an
  archive whose binary runs. Not done, for the owner: the tag, the release, the repository topic,
  a catalog entry, plugin images.

## 13. Checks, problems and ntfy

- Checks (spec §17): `[machines.x.checks]` with `dir` and `watch`; one `<name>.json` per check
  (contract v1, after node_exporter's textfile collector) read on each `/api/v1/machine` into
  `MachineState.checks`, stale reports `fail`, or `paused` while game mode is on.
- Problems: the plugin's `health.ts` rules ported to `treile-core::problems`, plus checks and
  `always_on`, carried by `/api/v1/fleet` as `problems`; the plugin, the phone page and MCP show
  them, falling back to their own rules for 0.2 agents.
- ntfy: the `[notify].machine` agent publishes new danger problems every 60 s with the plugin's
  transition and cooldown rules, and a resolved message under the same `X-Sequence-ID`.
- Exit: a scraper that writes a `fail` report, or stops writing, turns the light red in Orca and
  on the phone, and a phone subscribed to the topic gets one notification, then "Resolved".
- Test: pure unit tests for the contract, the problem rules and the alert steps; the reader
  against a temporary directory (symlink, world-writable directory, oversized file); the fleet
  answer's problems with peers alive and dead; a publish to a local listener checking the headers;
  the topic absent from `Debug`, errors and the state file; plugin tests for both paths.
- Built 2026-12-06 (`crates/treile-core/src/checks.rs`, `problems.rs`,
  `crates/treile/src/checks.rs`, `notify.rs`). Not checked on a real machine: root reading a
  user's directory on crowpc-dev, and ntfy delivery to a phone (Android replacing the message, iOS
  **UNVERIFIED**). The exit check is for the owner.

## Later (not planned)

macOS window placement (§11), Hyprland/Sway backends (IPC is simple; add when someone
runs them), push updates (`Subscribe`/`PropertiesChanged` and a WebSocket `/api/v1/events`),
Docker restart, metrics history, Windows event log, app-capability grants for mutation (spec Q9),
pausing Orca agents themselves (needs an Orca host method that does not exist yet).
