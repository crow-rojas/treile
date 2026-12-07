# Treile: design spec

Status: design, 2026-12-02. Build order in [plan.md](plan.md).

Every claim about another project carries its source. **UNVERIFIED** marks what was not checked
against a primary source or on a real machine; each one is a task in the plan or an open question.
**Verified 2026-12-02** marks what was checked in the review of that date (Orca 1.4.282 CLI and
`main` sources, Tailscale 1.104 CLI, crates.io API, Beszel and Cockpit `main`, crowpc-dev).

## 1. What and why

Coding agents now run unattended on several machines at once: a home Windows 11 gaming PC with a
WSL2 distro (crowpc / crowpc-dev in the worked example), an office Linux tower, a MacBook. Each
machine carries systemd services and timers the agents depend on (scrapers, a CI node, a headless
Orca server, Docker), browser windows the agents drive, and a person who also uses the machine.

Today that is watched with `ssh` and `systemctl`, and arranged by hand: Chrome windows the agents
open land on the person's virtual desktop and take focus, and heavy jobs keep running while the
person plays a game. Treile does three things:

1. **Watch**: services, timers, their logs, Docker containers, CPU/memory, per machine, in one view
   inside [Orca](https://github.com/stablyai/orca) (the IDE the agents run in), on a phone, and
   for the agents themselves over MCP.
2. **Arrange**: keep each agent window on the virtual desktop and monitor `fleet.toml` assigns it,
   never stealing focus from the person.
3. **Yield**: a game mode that pauses heavy agent work while the person plays, and restores it
   after.

## 2. Shape

```
 Mac (Orca desktop)                    crowpc (Windows 11)          crowpc-dev (WSL2 Ubuntu)
 ┌──────────────────────┐              ┌───────────────────┐        ┌─────────────────────┐
 │ Orca plugin           │  HTTPS over  │ treile agent      │  peer  │ treile agent        │
 │  worker (Node) ───────┼──tailnet────▶│  windows, tasks,  │◀──────▶│  systemd, journal,  │
 │  panel, status bar,   │              │  game detection   │        │  docker, metrics    │
 │  notifications        │              │ tailscale serve   │        │ tailscale serve     │
 │ treile agent (metrics)│              └───────────────────┘        └─────────────────────┘
 └──────────────────────┘                     ▲                              ▲
       agents launched by Orca ── MCP http://127.0.0.1:7307/mcp (local agent, read-only)
       phone browser ── https://<machine>.<tailnet>.ts.net/  (page served by any agent)
```

- **Agent** (`treile agent`): one Rust binary per OS instance. crowpc runs two: one on Windows
  (windows, scheduled tasks, game detection) and one in WSL (systemd, journal, Docker), because
  neither side can do the other's job well (§6, §8). Each reads the same `fleet.toml`, knows its
  peers, and answers for itself plus a fan-out view of the fleet.
- **Orca plugin** (`plugin/`): the UI. A sidebar panel, a status bar traffic light, commands,
  notifications, and an MCP server contribution for the agents Orca launches.
- **Phone page**: one static HTML file every agent serves at `/`.

No hub, no database. State lives on each machine and is read live.

## 3. Decisions

Each with the alternatives considered and why this one.

### D1. A per-machine agent in Rust

- Chosen: Rust, single static binary, tokio + axum.
- Alternatives: Go (Beszel's choice, mature systemd/Docker libraries); Node inside the Orca
  worker over SSH (no install, but SSH per poll and no window access on Windows); Python.
- Why: the owner asked for Rust; windows-rs gives first-class COM/Win32 access; one binary per
  target via `dist` (§13). Beszel shows a single small agent per host is the right shape
  ([Beszel README](https://github.com/henrygd/beszel)).

### D2. Orca plugin as the UI, profile `trusted-worker`

- Chosen: `execution: "trusted-worker"` with a components panel (`ui: "components"`), a worker
  (`main`), status bar items, settings, notifications and `mcpServers`.
- Alternatives and why not:
  - `sandboxed-ui` (panel only): plugin frames and components modules have **no network**:
    "anything not in your plugin folder, `data:` or `blob:` fails to load, whatever your own CSP
    says, and the frame makes no connections, requests or DNS lookups of its own"
    ([plugin-authoring.md](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-authoring.md#files-and-assets));
    network is denied at the Electron session, not by CSP
    ([plugin-isolated-frames.md](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-isolated-frames.md)).
    A panel cannot reach a Tailscale URL, so it cannot show live data.
  - `declarative`: status bar items and `mcpServers` alone fit here, but its status bar is static;
    `statusBar.update` is worker-only ([plugin-host-api.md](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-host-api.md)).
  - The host API has no fetch method for panels either, and commands without an `action` need
    `main` (plugin-manifest.md, CommandContribution).
  - So `trusted-worker` is the lowest profile that works: the worker (Node, runs as the user) does
    the HTTP; the panel asks it with `plugin.request` and listens to `orca.panels.post`.
- Where the worker runs: "always on the desktop machine, even when the agent does not"
  ([plugin-authoring.md](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-authoring.md#frames-windoworca)).
  So it reaches the fleet from the Mac over the tailnet, never from the remote host.
- A plugin with `main` and status bar items "has its worker started when it is enabled and kept
  running while it stays enabled" (host API, `statusBar.update`), which is what a traffic light and
  failure notifications need. The worker process model is experimental and "workers may be stopped
  at any time" (plugin-authoring.md, Stability), so the worker keeps no state it cannot rebuild from
  one poll. The worker environment withholds tokens and display variables (plugin-authoring.md);
  Treile needs neither.

### D3. Tailscale for transport and identity, no auth of our own

- Chosen: each agent listens only locally; `tailscale serve` publishes it on the tailnet with
  HTTPS, and adds `Tailscale-User-Login`, `Tailscale-User-Name`, `Tailscale-User-Profile-Pic`.
  The agent requires `Tailscale-User-Login` to be in `[auth].allow`
  ([Tailscale Serve docs](https://tailscale.com/kb/1312/serve)).
- Facts that shape it (same source, verified 2026-12-02): serve strips incoming copies of those
  headers; they are **not set for traffic from tagged devices** nor for Funnel; "any user that can
  call your service directly (rather than with the Serve URL) could trivially provide their own
  values", so the backend listens only locally. Serve proxies to a Unix socket on Linux/macOS/BSD
  (`tailscale serve --bg unix:/path`, root needed; `tailscale serve --help`, 1.104), not on Windows.
- What the header proves: the **owner of the sending device**, not the process. Any process on any
  untagged device of an allowed user (a coding agent on crowpc-dev included) can call a peer's
  serve URL and arrive as the owner. That is the real trust boundary (§10).
- Alternatives: our own tokens (secrets to rotate, the owner asked not to); mTLS; LocalAPI `whois`
  per connection (crate `tailscale-localapi`, MIT, has `whois`): it names the same device owner, so
  it closes only the loopback forgery on Windows/macOS, not the boundary above. The lever that does
  narrow it is Tailscale app capabilities: an ACL grant scoped by source device, forwarded by
  `tailscale serve --accept-app-caps` as `Tailscale-App-Capabilities` (Tailscale ≥ 1.92). Q9.
- Consequence for peer calls (Windows agent → WSL agent for game mode, fan-out): untagged nodes
  owned by the owner get the owner's login in the headers; tagged nodes would get none. The spec
  assumes untagged personal nodes (true on crowpc-dev today: `tailscale status` shows it under the
  owner's login, no tags, verified 2026-12-02). Open question Q3.

### D4. systemd over D-Bus (zbus), journal via `journalctl -o json`

- Chosen: zbus with the generated `zbus_systemd` proxies to `org.freedesktop.systemd1`, for the
  system manager and the user manager (§6 for how root reaches the latter); `Subscribe`
  for push updates later (v1 reads on request; the plugin polls); `FreezeUnit`/`ThawUnit` for game
  mode ([org.freedesktop.systemd1](https://www.freedesktop.org/software/systemd/man/latest/org.freedesktop.systemd1.html)).
  `zbus_systemd` features `systemd1` + `zbus-async-tokio`; Manager has `list_units_by_patterns`,
  `freeze_unit`, `thaw_unit` (verified 2026-12-02 in the published source).
  Journal through `journalctl -q -o json --unit=<u> [--follow] [--after-cursor=<c>]` spawned with a
  fixed argv.
- Alternatives: shelling out to `systemctl` for state (parsing text, no push); libsystemd FFI for
  the journal (C dependency and cross-compile pain, see research notes §14); `sdjournal` (MIT,
  pure-Rust reader with cursors and follow, but first released 2026-01, one author, needs Rust
  1.100): revisit when it matures.
- Why: D-Bus is the stable systemd API, pure-Rust zbus avoids a C toolchain; `journalctl -o json`
  is a documented, stable output and is what Cockpit uses for its logs page; Beszel also shells
  out to `journalctl` (§14).

### D5. Window placement per OS backend, never focus

- Windows: [winvd](https://crates.io/crates/winvd) (Rust port of the approach in
  [Ciantic/VirtualDesktopAccessor](https://github.com/Ciantic/VirtualDesktopAccessor)) for moving
  windows between desktops; Win32 `SetWindowPos` with `SWP_NOACTIVATE | SWP_NOZORDER` for monitor
  and rect; never `SetForegroundWindow`.
- Linux: X11 EWMH `_NET_WM_DESKTOP` via x11rb; KWin scripting over D-Bus on Plasma; Hyprland and
  Sway IPC later. GNOME has no public API (extension only): not supported.
- macOS: no supported API to move another app's window between Spaces; out of scope (§11).
- Alternative: AutoHotkey + VD.ahk on Windows (proven, but a second runtime and no API).
- Why: the person's focus is the hard constraint. Every backend moves windows without activating
  them, and the rule engine is shared and pure.

### D6. Game mode is detected on Windows and acted on everywhere

- Detection: `SHQueryUserNotificationState` (full-screen D3D, busy/presentation), the foreground
  executable in a `games` list, or a manual toggle, with hysteresis.
- Action: Windows agent ends listed scheduled tasks; peers stop listed timers and freeze listed
  services (cgroup freezer through `FreezeUnit`), journalling what they changed so `off` restores
  exactly that.
- Alternative: Windows' own Game Mode (no hook for third parties; the crowpc research found none
  either, `~/crow-os/docs/workstations/research/2026-11-18-pc-como-agente.md`); stopping the
  whole WSL VM (`wsl --shutdown`: kills Orca servers and agent sessions).
- Why: freezing keeps processes and their state (a scrape mid-session resumes); stopping timers
  keeps new sessions from starting.

### D7. MCP from the local agent over loopback, read-only

- Chosen: every agent also serves `POST /mcp` (streamable HTTP) on `127.0.0.1:7307`, read-only
  tools. The plugin contributes `{"name": "treile", "url": "http://127.0.0.1:7307/mcp"}`.
- Why: `contributes.mcpServers` entries are fixed in the public manifest, with no headers and no
  secrets ([plugin-authoring.md, MCP servers](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-authoring.md#mcp-servers)),
  so a per-user tailnet URL cannot go there. A loopback URL is the same on every host, and the
  agent Orca launches talks to the Treile agent on its own machine, which fans out to the fleet.
- Alternative kept as fallback: `{"command": "treile", "args": ["mcp"]}`, a stdio server from the
  same binary (needs `treile` on the agent host's PATH), or the person adds the server by hand in
  Orca's Settings → MCP servers, which needs no plugin. Verified 2026-12-02: the manifest in §12,
  with this `http://127.0.0.1` URL, passes `orca plugin validate` (1.4.282); Orca's `BotToolUrl`
  accepts any http(s) URL without credentials. Built in plan task 9: tools `fleet_status`,
  `unit_status`, `unit_logs`, with `treile mcp` the stdio form of the same tools.
  **UNVERIFIED**: that agents actually connect to it,
  and whether a contribution reaches agents on a remote Orca server host (docs: "on each host where
  the plugin is installed and enabled"). Q4.
- Read-only because the callers are the agents the person is supervising. This keeps the MCP
  surface itself from mutating; it does not stop a prompt-injected agent with a shell from calling a
  serve URL directly (D3, §10, Q9).
- Loopback HTTP is reachable from web pages through DNS rebinding, so the local listener checks
  `Host` (only `127.0.0.1:<port>` / `localhost:<port>`) and rejects any `Origin` that is not absent
  or loopback, as the MCP streamable-HTTP transport asks servers to.

### D8. One file, `fleet.toml`, the same on every machine

- Chosen: TOML read with serde (`deny_unknown_fields`); one `[machines.<name>]` section per OS
  instance; the agent picks its own by `--machine` or by host name among the machines of its own
  OS (a WSL distro reports the Windows computer name: crowpc-dev's is `CrowPC`, verified
  2026-12-02, so the name alone is ambiguous). The file is read from `--config`, else
  `$TREILE_CONFIG`, else `/etc/treile/fleet.toml` (Linux),
  `~/Library/Application Support/Treile/fleet.toml` (macOS, a per-user LaunchAgent, since after
  v0.1.0) or `%ProgramData%\Treile\fleet.toml` (Windows). Copied to each machine (dotfiles,
  `scp`, or the KB repo); `treile check` validates it.
- Alternatives: per-machine files (peers would drift); config pushed by a hub (needs a hub).

## 4. Config: `fleet.toml`

The worked example, crowpc (Windows) and crowpc-dev (its WSL distro) plus the Mac. Unit, task and
check names are generic stand-ins (`scraper-*`, `ci-runner`, "Browser task"); tailnet names are
placeholders.

```toml
version = 1

[auth]
allow = ["owner@example.com"]      # Tailscale-User-Login values allowed through serve
port = 7307                        # local listener for MCP and the read-only API

[game_mode]
detect_on = "crowpc"               # machine whose agent decides
games = ["eldenring.exe", "cs2.exe", "*.exe:fullscreen"]
on_after_seconds = 10
off_after_seconds = 60

[notify]                           # phone notifications through ntfy
machine = "crowpc-dev"             # the one agent that sends
topic_file = "/etc/treile/ntfy-topic"  # holds the topic; readable by the agent only

[machines.crowpc]
os = "windows"
url = "https://crowpc.<tailnet>.ts.net"
always_on = true                   # unreachable is a danger, not a warning
peers = ["crowpc-dev", "mac"]

  [machines.crowpc.tasks]           # Windows Task Scheduler
  watch = ["Browser task", "CI log window", "Claude log window",
           "Healthcheck crowpc", "WSL dev keepalive"]
  control = ["CI log window", "Claude log window"]   # never a browser task (§9)

  [machines.crowpc.game_mode]
  peers = ["crowpc-dev"]           # tell these agents to pause too

  [machines.crowpc.windows]
  backend = "auto"                 # winvd, falls back to read-only
  human_desktop = 1                # never move anything here unless a rule says so

  [[machines.crowpc.windows.rules]]
  name = "agents-chrome"
  exe = "chrome.exe"
  title = '^Agents\b'              # Chrome "Name window" title
  desktop = 2
  monitor = 1                      # 1-based, in Windows' display order
  rect = "left-half"               # or "maximized", "x,y,w,h"

  [[machines.crowpc.windows.rules]]
  name = "extraction-chrome"
  exe = "chrome.exe"
  aumid = '\.UserData\.Profile8$' # every window of Chrome's "Profile 8" directory, named or not
  desktop = 2
  monitor = 1
  rect = "right-half"

  [[machines.crowpc.windows.rules]]
  name = "log-windows"
  title = '^(CI|Claude) log$'
  desktop = 2

[machines.crowpc-dev]
os = "linux"
hostname = "crowpc"                # WSL inherits the Windows computer name
url = "https://crowpc-dev.<tailnet>.ts.net"
always_on = true
peers = ["crowpc", "mac"]

  [machines.crowpc-dev.systemd]
  user = "you"                     # whose user manager the user: units live on
  watch = ["scraper-*.service", "scraper-*.timer", "orca-serve.service", "docker.service",
           "tailscaled.service", "healthcheck-*.timer", "healthcheck-*.service",
           "user:ci-runner.timer", "user:ci-runner.service", "user:ci-runner-run@*.service"]
  control = ["scraper-*.service", "scraper-*.timer", "scraper-dashboard.service",
             "user:ci-runner.timer"]

  [machines.crowpc-dev.docker]
  socket = "/var/run/docker.sock"

  [machines.crowpc-dev.game_mode]
  pause_timers = ["scraper-*.timer", "user:ci-runner.timer"]
  freeze_units = ["scraper-*.service", "user:ci-runner-run@*.service"]

  [machines.crowpc-dev.checks]     # health reports any program writes
  dir = "/home/you/.local/state/treile-checks"
  watch = ["scraper-*", "backup-*"]

[machines.mac]
os = "macos"
url = "https://mac.<tailnet>.ts.net"
peers = ["crowpc", "crowpc-dev"]
```

Rules:

- Selection: `--machine <name>`, else the one machine whose `os` is the running OS and whose
  `hostname` (default: the section name) matches the host name, case-insensitively on the first
  DNS label (`CROWPC` = `crowpc`, `mac.local` = `mac`). Two machines of one OS with the same host
  name are an error. A Mac named `Someones-MacBook-Pro` needs `hostname` or `--machine`.
- `[machines.x].port` overrides `[auth].port` for one machine. A Windows host and its WSL2
  distro share `localhost`: in WSL's default NAT mode, localhost forwarding relays the distro's
  `127.0.0.1` ports to Windows (crowpc runs NAT mode, `wslinfo --networking-mode`, 2026-12-02),
  so the two agents on crowpc cannot both use 7307. The worked install gives the Windows agent
  7317, whose tailnet listener is then 7318. The plugin's MCP URL stays 7307, the WSL agent,
  where Orca's agents run.
- `user:` prefixes a unit of the user manager of `[machines.x.systemd].user` (required when any
  `user:` unit is listed); without it, the system manager.
- A unit is controllable only if it matches both `control` and `watch` (checked at request time,
  so no glob-subset logic is needed); everything else is read-only. `orca-serve`,
  `docker` and `tailscaled` are watched, not controlled, in the example: restarting them from a
  phone could cut the connection that is restarting them.
- Globs are systemd's own `ListUnitsByPatterns` patterns, so listing matches like `systemctl`.
  A unit name a caller sends (log, and later control, requests) is checked before anything is
  spawned or called, with the same `fnmatch(3)` semantics reimplemented in `treile-core`
  (`allowlist.rs`; systemd matches with `fnmatch(pattern, name, 0)`).
  Windows task names are exact.
- `always_on = true` marks a machine that should always answer (a desktop, a server): when it
  does not, the problem is a danger and pages (§17). Without it an unreachable machine is a
  warning, so a laptop that sleeps never pages anyone.
- `[machines.x.checks]`: `dir`, an absolute path on that machine's OS, holds one report file per
  check (§17); `watch` (not empty) lists globs on the check name, matched with the same `fnmatch`
  as unit globs. A check outside `watch` is never read.
- `[notify]` (optional): `machine` is the one agent that publishes the fleet's danger problems to
  ntfy (§17); `ntfy_url` defaults to `https://ntfy.sh`; `topic_file` and the optional
  `token_file` are absolute paths of files holding the topic and an access token. The topic is a
  secret (anyone who knows it reads the notifications), so it never appears in `fleet.toml`
  (§10). `treile check` prints `[notify]` on that machine: paths only.
- A 0.2 agent refuses a file with `always_on`, `checks` or `[notify]` (unknown fields), so upgrade
  every agent before adding them.

## 5. Agent API

Versioned under `/api/v1`, JSON, served on two listeners (§10):

| Route | Listener | Purpose |
| --- | --- | --- |
| `GET /api/v1/health` | both | liveness, version, backends and their state (`ok`, `degraded`, `off`) |
| `GET /api/v1/machine` | both | this machine: metrics, units/tasks, containers, game mode, window state |
| `GET /api/v1/fleet` | both | this machine (always first) plus every peer's `/machine`, fetched in parallel, 2 s timeout, unreachable marked |
| `GET /api/v1/units/{unit}/logs?lines=200&since=` | both | journal lines (Linux) or the task's log file (Windows), watched units only, capped at 2000 lines |
| `POST /api/v1/units/{unit}/{start,stop,restart}` | tailnet | `control` units only |
| `POST /api/v1/tasks/{task}/{run,end}` | tailnet | Windows tasks in `control` |
| `GET /api/v1/windows`, `POST /api/v1/windows/apply` | read: both, apply: tailnet | rules and where each window is |
| `GET /api/v1/game-mode`, `POST /api/v1/game-mode` | read: both, write: tailnet | `{state, source, since, paused: [...]}`; body `{mode: "on"\|"off"\|"auto"}` |
| `POST /mcp` | local | MCP streamable HTTP, read-only tools |
| `GET /` | both | phone page |

Unit names in paths are checked against `watch` before anything else; a name outside it is `404`,
not passed to systemd. A watched unit outside `control` is `403` on the action routes. An action
queues a systemd job in `replace` mode and answers `{unit, action, job, result}`, waiting up to 5 s
for the job's `JobRemoved` (no `result` if it still runs); a polkit or D-Bus refusal is 403, any
other failure 502. Mutating requests on the tailnet listener also need no `Origin` or this
machine's own HTTPS origin, and no cross-site `Sec-Fetch-Site`: otherwise a page on any web site,
opened in a browser on an allowed device, could POST through `tailscale serve` with the owner's
identity. No route takes a command, a path or a unit name that is not in the config.
Every listener rejects a request not addressed to it (DNS rebinding) with 421, and the body says
what arrived: the local listener accepts `Host` `127.0.0.1:<port>` or `localhost:<port>`. Behind
`tailscale serve`, the tailnet listener checks `X-Forwarded-Host`: serve always sets it to the
name the caller used (replacing any copy the caller sent) and, for a `unix:` backend, rewrites
`Host` to `localhost` (Tailscale 1.104.7 `ipn/ipnlocal/serve.go`; found live on crowpc-dev
2026-12-02, where checking `Host` alone answered 421 to every request). So `X-Forwarded-Host`, when
present, must be the host of the machine's `url` (with or without `:443`) and `Host` that name or
`localhost`; without it, `Host` must be the name. A WebSocket
`/api/v1/events` for push is later: v1 clients poll (15 s), which a traffic light tolerates.

Fields added in 0.3, each left out when empty so 0.2 peers and old plugins read the answers
unchanged: `/machine` has `checks` (`[{name, status, summary, at, age_secs, error}]`, status
`ok`, `warn`, `fail` or `paused`; §17), and `/fleet` has `problems`
(`[{key, severity, message}]`, severity `danger` or `warning`), judged once by the answering agent
(§17). The plugin, the phone page, MCP and ntfy show those problems instead of each judging the
fleet; with a 0.2 agent (no `problems`) the plugin and the page fall back to their own rules.

## 6. Linux agent

- Runs as a system service (root) so it can read the system journal and control system units.
- `user:` units: root **cannot** open the user's bus directly (verified on crowpc-dev 2026-12-02:
  `sudo busctl --address=unix:path=/run/user/1000/bus` fails with "Transport endpoint is not
  connected", dbus-broker), while `sudo systemctl --user -M <user>@ is-active ci-runner.timer` works
  through machined. So the agent reaches the user manager the same way: a `systemd-stdio-bridge
  --bus-path=unix:path=/run/user/<uid>/bus` running as that user (what `-M <user>@` starts), its
  stdin and stdout one end of a socketpair whose other end zbus uses, with ANONYMOUS auth (the
  bridge serves anonymously; EXTERNAL would claim root's uid to a bridge running as the user). As
  root the bridge starts under `setpriv --reuid --regid --init-groups`; as that user, directly.
  Verified 2026-12-02 on crowpc-dev running as the user (all three `user:ci-runner*` units listed);
  the root/`setpriv` path is **UNVERIFIED** until the agent runs as a service. The user has
  `Linger=yes` on crowpc-dev, so the manager runs without a login.
- `user:` logs: as root, `journalctl --user-unit X` matches root's own UID and returns nothing
  (verified on crowpc-dev); the agent builds the match itself:
  `_SYSTEMD_USER_UNIT=X _UID=<uid> + USER_UNIT=X _UID=<uid>` (the unit's processes, or the user
  manager's messages about it). Verified 2026-12-02: the same 40 entries as `journalctl --user -u
  ci-runner.service` run as the user.
- Journal access: without root, `journalctl --system` fails with "insufficient permissions"
  unless the user is in `systemd-journal`/`adm`; the agent reports `journal: degraded` then
  (Beszel's probe, §14).
- State: `ListUnitsByPatterns(states=[], patterns=watch)`, then per unit `ActiveState`, `SubState`,
  `Result`, `ExecMainStatus`, `ActiveEnterTimestamp`; timers add `NextElapseUSecRealtime`,
  `LastTriggerUSec`, and for timers with only monotonic triggers (`OnUnitActiveSec=`, e.g.
  `healthcheck-dev.timer`) `NextElapseUSecMonotonic` shifted to wall-clock time, as
  `systemctl list-timers` shows it (verified 2026-12-02). A timer whose `Result` is not `success`, or whose service last exited non-zero,
  is a failure for the traffic light.
- State is read per request (cached 2 s), so units created later, such as templated
  `ci-runner-run@<sha>.service` instances, show up without a re-list loop. Push is later.
- Docker: the Engine API over the Unix socket, read-only list of containers with state and health
  (crowpc-dev runs one Postgres per worktree). Restarting containers is not in v1.
- Metrics: `sysinfo` CPU, memory, swap, disks, load average, uptime. In WSL these are the VM's
  numbers, not the Windows host's; the Windows agent reports the host (no load average there:
  `sysinfo` returns `Unsupported` on Windows).

## 7. Windows agent

- Process model: runs **in the owner's interactive session**, launched by a scheduled task
  "At log on" for that user with an Interactive logon, through `conhost.exe --headless` (no
  window). That is the one way Treile starts anything on Windows, and it starts only the fixed
  `treile agent`; there is no endpoint that runs commands in the session (§10, no exec).
  Verified 2026-12-02 on crowpc: a one-shot probe started this way read the real displays
  (DISPLAY1 2560x1440 primary, DISPLAY2 1920x1080 at 2560,0). `treile displays` lists displays
  as Windows numbers them (number, primary, bounds, work area, scale) so rules are written
  without guessing; it and the agent detect session 0 or a hidden window station and say so
  instead of reporting the fake display. Not a Windows service: services live in session 0,
  which has no access to the user's desktop or windows
  ([Session 0 isolation](https://learn.microsoft.com/en-us/windows/win32/services/interactive-services)).
  Seen on crowpc: over SSH (a non-interactive session) PowerShell reports one 1024×768 display and
  Chrome processes with no window titles, though Chrome windows are open on the desktop.
- Scheduled tasks: Task Scheduler 2.0 COM (`ITaskService`, `IRegisteredTask`) for state, last run
  time, last result, next run; `Run`/`Stop` for `control` tasks. Logs come from a per-task
  `log = "C:\\..."` file in the config, tailed; tasks have no journal.
- Tailscale runs on Windows too (service `Tailscale` running on crowpc), so the Windows agent is
  published by the Windows `tailscale serve`, the WSL agent by WSL's `tailscaled`: two tailnet
  nodes, as today (crowpc-dev is its own node at 100.75.128.93).

## 8. Window rules

- Matching, in order, first rule wins: `exe` (process image name), `title` (regex on the window
  title), optional `class` (Win32 class / `WM_CLASS`), and on Windows `aumid` (regex on the
  window's AppUserModelID). Every Chrome profile window shares one browser process, so the
  process command line (`--profile-directory="Profile 8"` in the "Browser task" task on
  crowpc) identifies only the first profile launched, and not even that when Chrome was already
  running. Window titles are `<page> - Google Chrome` without the profile
  ([window_metadata_controller.cc](https://source.chromium.org/chromium/chromium/src/+/main:chrome/browser/ui/window_metadata/window_metadata_controller.cc)),
  unless the window was named with Chrome's "Name window" (or `--new-window --window-name=X`).
- Chrome profiles: the key is the AppUserModelID. Chrome sets it on every browser window in
  `WM_CREATE`, before the window is shown, normal and popup windows alike (extensions'
  `chrome.windows.create` included): `<User Data dir>.<profile dir>` keeping only letters,
  digits and dots, so `Profile 8` is `Chrome.UserData.Profile8`, the Default profile plain
  `Chrome` ([shell_integration_win.cc](https://source.chromium.org/chromium/chromium/src/+/main:chrome/browser/shell_integration_win.cc),
  [browser_window_property_manager_win.cc](https://source.chromium.org/chromium/chromium/src/+/main:chrome/browser/ui/views/frame/browser_window_property_manager_win.cc)).
  Verified on crowpc 2026-12-03: the Extraction window reads `Chrome.UserData.Profile8`, Agents
  `Chrome.UserData.Profile9`. The agent reads it with `SHGetPropertyStoreForWindow` and
  `PKEY_AppUserModel_ID` and lists it as `aumid`. Anchor the regex at the end
  (`\.UserData\.Profile8$`): a per-user install may prefix or shorten the `Chrome` part, and
  `Profile80` must not match. App, PWA and DevTools windows get `Chrome.<app>.<profile>` instead.
- Triggers: a WinEvent hook (`EVENT_OBJECT_SHOW`, `EVENT_OBJECT_NAMECHANGE`) so a window is placed
  when it appears or when its title becomes the named one, plus a reconcile pass every 30 s and
  on `POST /windows/apply`.
- Placement: desktop first (winvd `move_window_to_desktop`; `get_desktop_by_window` to read), then monitor and rect with
  `SetWindowPos(hwnd, NULL, x, y, w, h, SWP_NOACTIVATE | SWP_NOZORDER)`. Minimized windows are
  moved between desktops but not restored. The agent never activates a window, never switches the
  current desktop, and records the foreground window before and after each move in debug logs so a
  focus steal is visible.
- Probe first (plan task 7): the agent runs `treile desktops-probe` in a child process before
  it calls winvd itself, because a wrong vtable on an unknown build may crash rather than fail.
  `rect = "maximized"` on Windows fills the monitor's work area instead of entering the maximized
  state, since `SW_MAXIMIZE` activates the window. Scheduled tasks are listed among the units as
  `manager: "task"` (state, last result, last and next run), with
  `POST /api/v1/tasks/{task}/{run,end}` for `control` tasks.
- Degraded mode: if the undocumented interface fails (unknown build), the agent makes no desktop
  moves, still applies monitor/rect, and shows `virtual_desktops: degraded` (with the build) and
  `window_rules: degraded` in health. Window desktops are reported as unknown then: the documented
  `IVirtualDesktopManager::GetWindowDesktopId`
  ([Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ivirtualdesktopmanager))
  gives a GUID that no documented call maps to a desktop number (found in plan task 7).
  The documented `MoveWindowToDesktop` cannot be the fallback for other processes' windows
  (research note §14).
- Linux X11: set `_NET_WM_DESKTOP` by sending a client message to the root window (EWMH), move
  and resize with `_NET_MOVERESIZE_WINDOW` (`ConfigureWindow` when the WM lacks it), maximize with
  `_NET_WM_STATE`, every request marked as from a pager (source 2); never `_NET_ACTIVE_WINDOW` or
  `_NET_CURRENT_DESKTOP`. `exe` matches the process name behind `_NET_WM_PID` (`/proc/<pid>/comm`),
  ignoring a `.exe` suffix so one rule serves Windows and Linux; `class` matches either `WM_CLASS`
  string. Monitors are RandR `GetMonitors`, numbered from 1 left to right then top to bottom,
  inside `_NET_WORKAREA`. The root agent finds the desktop session in the user manager's
  environment (`DISPLAY`, `XAUTHORITY`, `XDG_CURRENT_DESKTOP`, what desktop sessions import with
  `dbus-update-activation-environment --systemd`) and authenticates with that display's
  `MIT-MAGIC-COOKIE-1`. It connects to the display's Unix socket, and to the abstract socket that
  libxcb also tries. Linux polls every 5 s instead of following window events. Verified
  2026-12-02 on Xvfb + openbox (CI and crowpc-dev): windows land on the rule's desktop and half,
  the active window and current desktop do not change, and a second pass changes nothing.
  KWin (Wayland or X11): a small generated script loaded through `org.kde.kwin.Scripting` that
  sets `window.desktops`, the output and `frameGeometry` for matching windows (Plasma 6), skipping
  `workspace.activeWindow`. **UNVERIFIED** on a real Plasma session: the script logic is tested in
  Node against a mock `workspace`, and KWin's `exe` is approximated by `resourceName`. Hyprland
  (`movetoworkspacesilent`) and Sway (`move container to workspace`, `no_focus`) are later.

## 9. Game mode

State machine per deciding machine: `off → pending_on (10 s of signal) → on → pending_off (60 s
without) → off`; a manual `on`/`off` wins until set back to `auto`.

Signals (Windows): `SHQueryUserNotificationState` returning `QUNS_RUNNING_D3D_FULL_SCREEN`,
`QUNS_BUSY` or `QUNS_PRESENTATION_MODE`
([Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/api/shellapi/ne-shellapi-query_user_notification_state));
the foreground window's executable in `games`; `*.exe:fullscreen` matches any foreground window
that covers its monitor (borderless-windowed games do not report D3D full screen; research note
§14).

Actions, each recorded in a state file (`game-mode.json` in the agent's state directory) before
it is done:

- Windows: end `pause_tasks` (Task Scheduler `Stop`); on off, `Run` only those that were running.
  Never list a task that starts a browser in `pause_tasks` or `control`: ending a task also ends
  every process whose image is the task's program path (`tasks.rs` `end()`, `procs::by_image`),
  and for a browser that is every window of that browser on the PC, the person's own included.
- Linux peer: `StopUnit` on active timers in `pause_timers`, `FreezeUnit` on running services in
  `freeze_units`; on off, `ThawUnit` then `StartUnit` on exactly the recorded timers.
- On agent start, a non-empty state file with game mode off restores it (crash safety).
- A peer's pause is a lease: the deciding agent re-sends `on` every 60 s, and a peer that hears
  nothing for 5 minutes restores by itself, so a crashed Windows agent or a stopped WSL network
  never leaves timers paused for good.
- Agents read game mode through MCP and can back off on their own; pausing Orca's own agent
  sessions needs a host method Orca does not offer (§11).

## 10. Security

- **Trust boundary, stated plainly.** Mutation is open to anything that reaches a serve URL from
  a device owned by a login in `allow`: the person's phone and Mac, and also every process on those
  devices, including coding agents on crowpc-dev (D3). v1 accepts this because the mutations are
  few, allowlisted and reversible (start/stop/restart `control` units, run/end `control` tasks,
  game mode, apply window rules). Narrowing it is Q9.
- **Two listeners.** Tailnet listener: on Linux a Unix socket `/run/treile/tailnet.sock` owned by
  root, mode 0600 (systemd `RuntimeDirectory=treile`), proxied by
  `tailscale serve --bg unix:/run/treile/tailnet.sock` (syntax verified, 1.104), so a local process
  cannot hand-write identity headers. On Windows, `127.0.0.1:<port+1>`, where any local process can
  (Q5); macOS likewise unless its Tailscale build serves Unix sockets (**UNVERIFIED** for the App
  Store build). Whether serve stamps the owner's identity on a request from the node to itself
  is **UNVERIFIED**; if it does, the socket only blocks other local users, not same-host agents.
  Local listener: `127.0.0.1:7307`, read-only routes and `/mcp`, no identity, no mutation.
- **Local reads**: the local listener answers any local process of any user, including journal
  lines of watched units and, through fan-out, peers' state. Fine on single-user machines; on a
  shared host that leaks logs a normal user could not read (Q11).
- **Identity**: tailnet requests without a `Tailscale-User-Login` in `allow` get 403. Every
  mutation is logged with the login. `Host` is checked on both listeners (DNS rebinding).
- **Allowlists**: only `watch` units/tasks are visible, only `control` ones change. Listing uses
  systemd's own matcher on the configured globs; a caller's unit name must first parse as a plain
  unit name (systemd's characters and a unit-type suffix, so no glob, space, slash or option) and
  then match the globs with the same `fnmatch` semantics (§4). Globs never come from callers.
- **No exec endpoint**: no route runs a command, takes a path, or passes caller text to a shell.
  `journalctl` is spawned with a fixed argv and the unit name after validation.
- **Bind**: addresses are fixed in code (loopback or the Unix socket); the config sets only the
  port, so there is no way to ask for `0.0.0.0`.
- **Secrets**: one, the ntfy topic (and its optional access token) of `[notify]` (§17): whoever
  knows a topic on a public ntfy server reads its notifications. It lives in a file only the
  notifying agent reads (`topic_file`, root-owned 0600 on Linux), never in `fleet.toml`. The agent
  reads it on each tick, accepts only ntfy's topic characters (so it cannot change the URL), and
  never logs it, serves it, or puts it in an error (request errors are stripped of their URL); the
  state file holds problem keys, not the topic. Nothing else in Treile is secret. The plugin
  stores only the seed URL setting.
- **Check files** (§17): the Linux agent runs as root and reads a directory a user writes, so a
  directory writable by others is refused, files are opened with `O_NOFOLLOW` (and `O_NONBLOCK`,
  so a FIFO cannot hang it), only regular files owned by the directory's owner are read, at most
  64 KiB each, summaries are cut to 200 characters, and no error quotes a file.
- **Plugin**: capabilities `settings:own`, `storage:own`, `notifications:show`; no `secrets:own`,
  `terminal:*`, `agent:launch` or `workspace:write`.

## 11. Non-goals (v1)

- A tray icon or desktop app (Orca is the UI); a hub or metrics history (Beszel does that well).
- Moving windows between macOS Spaces (needs private APIs or SIP changes; yabai's approach).
- GNOME window placement (no API outside Shell extensions).
- Running commands on machines, editing units, deploying config.
- Pausing Orca agent sessions directly.
- Multi-user tailnets with roles: one `allow` list, everyone in it has full control.

## 12. Plugin

```json
{
  "manifestVersion": 2,
  "execution": "trusted-worker",
  "id": "treile",
  "name": "Treile",
  "version": "0.1.0",
  "license": "MIT",
  "repository": "https://github.com/crow-rojas/treile",
  "engines": { "orca": ">=1.4.276" },
  "pluginApi": 1,
  "main": "worker/main.ts",
  "contributes": {
    "panels": [{ "id": "fleet", "title": "Treile", "icon": "activity", "entry": "src/panel.tsx", "ui": "components" }],
    "statusBarItems": [{ "id": "fleet", "text": "Fleet", "icon": "activity", "tone": "neutral", "command": "treile.refresh" }],
    "commands": [
      { "id": "treile.gameMode.toggle", "title": "Treile: toggle game mode" },
      { "id": "treile.gameMode.auto", "title": "Treile: game mode automatic" },
      { "id": "treile.refresh", "title": "Treile: refresh fleet" }
    ],
    "settings": [
      { "key": "seedUrl", "title": "Agent URL", "type": "string", "placeholder": "https://machine.tailnet.ts.net" },
      { "key": "pollSeconds", "title": "Poll interval (s)", "type": "integer", "default": 15, "minimum": 5 }
    ],
    "mcpServers": [{ "name": "treile", "url": "http://127.0.0.1:7307/mcp" }]
  },
  "capabilities": [{ "kind": "settings:own" }, { "kind": "storage:own" }, { "kind": "notifications:show" }]
}
```

- This is the v1 target manifest; each plan task adds only what it uses (plan task 3). It passes
  `orca plugin validate` on 1.4.282 (verified 2026-12-02). `id` avoids the reserved
  `constructor`/`prototype` and the official-catalog-only `orca-` prefix.
- `publisher` left out: Orca derives it from the repository owner (`crow-rojas.treile`); needs
  `engines.orca >= 1.4.246` (plugin-manifest.md); the panel's `Tabs`, `Table`, `CodeView` and
  `Callout` are components catalog 2, since 1.4.247. `mcpServers` needs 1.4.276; the local Orca is
  1.4.282.
- The status bar item runs `treile.refresh`, not the game-mode toggle: a stray click on a traffic
  light should not pause the fleet. Opening the panel is not a built-in command `action`.
- Restart and log views are panel buttons calling worker handlers (`unit.restart`, `unit.logs`);
  palette commands take no arguments, so per-unit commands would mean one per unit.
- The panel uses `Tabs` (one per machine), `Table` (units), `KeyValue` (metrics), `CodeView`
  (logs, 64 KiB cap), `Callout` (degraded backends) from the components catalog
  ([plugin-declarative-ui.md](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-declarative-ui.md#catalog)).
- Plugin tooling used: `orca plugin create --template worker-panel` to start, `dev watch --check`,
  `shot`, `test`, `validate`, `release-entry` (local `orca plugin --help`, 1.4.282).
- Listing: free, publisher = repo owner, no tracking, source unminified
  ([listing policy](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-listing-policy.md)).
  Directory listing by repo topic `orca-plugin` and a version tag; catalogs pin a commit and
  content hash; the plugin lives in `plugin/`, so its catalog entry sets `source.path`
  ([plugin-catalog.md](https://github.com/stablyai/orca/blob/main/docs/reference/plugin-catalog.md)).
  Updates that add a capability, command, panel or event ask the user again. Nothing is released
  before plan task 12, so tasks declare access as they need it and the first public release asks
  once. Whether the directory (topic `orca-plugin`) lists a plugin that is not at the repository
  root is **UNVERIFIED** (the authoring guide's steps assume the root; catalogs support
  `source.path`). Q10.

## 13. Crates, tooling, release

Versions and licenses from the crates.io API on 2026-12-02. All are MIT or Apache-2.0, compatible
with an MIT project.

| Crate | Version | License | Use |
| --- | --- | --- | --- |
| tokio | 1.54.1 | MIT | runtime |
| clap | 4.6.10 | MIT/Apache-2.0 | CLI (`check`, `agent`, `mcp`), derive |
| regex | 1.13.2 | MIT/Apache-2.0 | window rule `title` |
| gethostname | 1.1.0 | Apache-2.0 | host name for machine selection |
| axum | 0.8.9 | MIT | HTTP (`ws` feature exists, for later push) |
| serde / toml | 1.0.229 / 1.2.3 | MIT/Apache-2.0 | `fleet.toml`, API types |
| serde_json | 1.0.154 | MIT/Apache-2.0 | `journalctl -o json` lines |
| tracing / tracing-subscriber | 0.1.44 / 0.3.23 | MIT | agent logs (`TREILE_LOG` filter) |
| rustix | 1.1.6 | MIT/Apache-2.0 | `geteuid`, `CLOCK_MONOTONIC` (already pulled in by zbus) |
| tower / http-body-util | 0.5.3 / 0.1.5 | MIT | tests only (`oneshot` on the router) |
| zbus | 6.6.0 | MIT | D-Bus |
| zbus_systemd | 0.26201.0 | MIT/Apache-2.0 | generated `systemd1` proxies, `zbus-async-tokio` feature |
| sysinfo | 0.40.5 | MIT | CPU, memory, disks, uptime; load average not on Windows |
| bollard | 0.22.0 | Apache-2.0 | Docker Engine API (container list) |
| reqwest | 0.13.5 | MIT/Apache-2.0 | peer client for `/fleet` (rustls with aws-lc-rs, ISC/Apache-2.0; OS trust store through `rustls-platform-verifier`) |
| windows | 0.101.0 | MIT/Apache-2.0 | Win32, COM, Task Scheduler |
| winvd | 0.0.49 | MIT | Windows virtual desktops (Windows 11 24H2 26100.2605+; pulls `windows` 0.58, a second copy) |
| x11rb / x11rb-protocol | 0.14.0 | MIT/Apache-2.0 | X11/EWMH, RandR monitors (`randr` feature) |
| rmcp | 3.12.1 | Apache-2.0 | official Rust MCP SDK; `transport-streamable-http-server` (tower service, `route_service` in axum) and `transport-io` (stdio) |
| schemars | 1.2.3 | MIT | JSON Schemas of the MCP tools' input and output (what rmcp's `#[tool]` uses) |

Rejected: `systemd` crate (libsystemd FFI, LGPL-2.1+ with exception, C toolchain); `sd-journal`
(AGPL-3.0, stale since 2021); `systemd-zbus` (stale since 2025-05); `libtailscale` (embeds
Tailscale but needs Go to build; serve does the job); `hyprland` crate (GPL-3.0+, would bind the
MIT binary; its IPC is a socket and a few commands, written by hand when needed); `planif`
(creates tasks, cannot read them; the `windows` crate's Task Scheduler COM is used directly);
`xcb-wm` (EWMH helpers on `xcb`, stale; the atoms are a few lines on x11rb). Kept in reserve:
`tailscale-localapi` 0.6.0 (MIT, `whois`) if Q5 asks for whois; `swayipc` 4.0.0 (MIT) for Sway.

All rows verified against the crates.io API on 2026-12-02 (clap, regex, gethostname added in plan
task 1, serde_json, tracing, rustix, tower and http-body-util in task 2, sysinfo, bollard and
reqwest in task 4, with `cargo info`).

Release with `dist` (crate `cargo-dist` 0.34.0, MIT/Apache-2.0; the crate named `dist` is an
unrelated placeholder): a pushed tag builds a GitHub
Release with archives plus shell and PowerShell installers
([dist book](https://github.com/axodotdev/cargo-dist/blob/main/book/src/installers/index.md)). It
does not install services: the systemd unit, the Windows logon task and the macOS LaunchAgent ship
as files plus `treile install-service` (prints or writes them; never runs elevated by itself).
CI: GitHub Actions on Linux, Windows and macOS runners (`fmt`, `clippy -D warnings`, `test`),
native builds, and on Linux the plugin checks (`plugin validate`, `plugin test`, `plugin check`)
with the Orca CLI from the desktop `orca-ide_<v>_amd64.deb`, unpacked with `dpkg-deb -x` and run
headless (Electron in Node mode). The headless `orca-server-linux-x64.tar.gz` validates but lacks
the plugin test runtime and typings (verified 2026-12-02, plan task 3).

## 14. Research notes and credits

What Treile copies, from where. Code is our own; approaches are credited in `CREDITS.md` too.

- **Prometheus node_exporter** (Apache-2.0, [textfile collector](https://github.com/prometheus/node_exporter#textfile-collector)).
  Copied idea: any program reports by writing a file into a directory the agent reads, written to
  a temporary name and renamed so a reader never sees half a file. Treile's checks (§17) use one
  small JSON file per check instead of Prometheus text, with a freshness limit per check.
- **ntfy** (Apache-2.0 and GPL-2.0, [binwiederhier/ntfy](https://github.com/binwiederhier/ntfy)).
  Used as a service, no code: `POST /<topic>` with `X-Title`, `X-Priority` and `X-Sequence-ID`
  ([publish docs](https://docs.ntfy.sh/publish/), verified 2026-12-06). A message published again
  with the same sequence ID replaces the first on Android and the web app; the docs show no iOS
  behaviour, where it may arrive as a new message (**UNVERIFIED**).
- **Beszel** (MIT, [henrygd/beszel](https://github.com/henrygd/beszel)). Copied: units listed with
  `ListUnitsByPatterns` and a check that systemd answers on the bus before using it
  (`GetManagerProperty("Version")`), read properties (`ActiveEnterTimestamp`, `Result`,
  `NRestarts`, `MemoryCurrent`, `CPUUsageNSec`), the compact state enum
  (`internal/entities/systemd/systemd.go`), a permission probe before offering logs
  (`journalctl --system --lines 1`), Docker through the Engine API on the Unix socket with
  `DOCKER_HOST` honoured and a Podman fallback (`agent/docker.go`), alert thresholds with a
  minimum duration (`internal/alerts/alerts_system.go`) for the traffic light. Not copied: its
  hub/agent protocol (SSH keys or WebSocket with token and signature, CBOR): Tailscale replaces it.
  Beszel's agent is read-only and system-bus only (verified 2026-12-02); Treile adds allowlisted
  control and the user manager. Its log read omits `--system` on purpose so user journals are
  included (`agent/systemd.go`).
- **Cockpit** (LGPL-2.1-or-later, [cockpit-project/cockpit](https://github.com/cockpit-project/cockpit)).
  Approach only, no code: logs through `journalctl -q --output=json [--follow]` with `--cursor=` /
  `--after=` (an abbreviation of `--after-cursor`) (`pkg/lib/journal.js`), resuming after a
  reconnect. Treile resumes with `--after-cursor` so the last line is not repeated.
- **VirtualDesktopAccessor** (MIT, [Ciantic/VirtualDesktopAccessor](https://github.com/Ciantic/VirtualDesktopAccessor))
  and its Rust crate `winvd`. Declares "at least 24H2 26100.2605, tested with 25H2 26200.8117";
  GUIDs are hard-coded per release, with no build detection
  ([README](https://github.com/Ciantic/VirtualDesktopAccessor/blob/rust/README.md),
  [interfaces.rs](https://github.com/Ciantic/VirtualDesktopAccessor/blob/rust/src/interfaces.rs)).
  One third-party report has it working on 26300 (DeskTabs,
  [PR #119](https://github.com/Ciantic/VirtualDesktopAccessor/pull/119)); an older Canary 26301
  broke it ([issue #81](https://github.com/Ciantic/VirtualDesktopAccessor/issues/81)).
- **VD.ahk** (MIT, [FuPeiJiang/VD.ahk](https://github.com/FuPeiJiang/VD.ahk)). Copied idea: a
  table of interface IIDs keyed by build number picked at runtime; builds 26100 and later share
  one row there. If winvd lags a build, this is our fallback design.
- **Documented virtual-desktop API**: `IVirtualDesktopManager` (`GetWindowDesktopId`,
  `IsWindowOnCurrentVirtualDesktop`, `MoveWindowToDesktop`)
  ([Microsoft Learn](https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-ivirtualdesktopmanager)).
  The docs state no restriction, but community reports say moving another process's window returns
  `E_ACCESSDENIED` (**UNVERIFIED**), and Chromium uses it only for its own windows
  ([Chromium doc](https://chromium.googlesource.com/chromium/src/+/dde7637fb2fe94de4c02dbe684070a83463e0708/docs/windows_virtual_desktop_handling.md)).
  So it serves reads only.
- **Full-screen detection**: Chromium combines `SHQueryUserNotificationState` with "the foreground
  window's rect equals its monitor's rect"
  ([fullscreen_win.cc](https://chromium.googlesource.com/chromium/src.git/+/57504b7decf3eeae3a508ad83c28ddb7ffdc68a8/ui/base/fullscreen_win.cc));
  Treile does the same, excluding the shell and desktop windows. Windows sends no event when full
  screen starts, so it polls (every 2 s). Raymond Chen on why the shell's heuristics misfire:
  [The Old New Thing](https://devblogs.microsoft.com/oldnewthing/20250522-00/?p=111211).
  That borderless-windowed games skip `QUNS_RUNNING_D3D_FULL_SCREEN` is **UNVERIFIED**; the rect
  check covers them either way.
- **Focus rules**: only the foreground process, a process it started, the one that got the last
  input, or after the lock timeout may set the foreground; otherwise the taskbar flashes
  ([SetForegroundWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-setforegroundwindow)).
  Treile never asks.
- **EWMH** `_NET_WM_DESKTOP` client message to the root window
  ([wm-spec 1.5](https://specifications.freedesktop.org/wm-spec/1.5/ar01s05.html)).
- **KWin**: `org.kde.kwin.Scripting.loadScript(path, pluginName)` then `start()`
  ([scripting.h](https://github.com/KDE/kwin/blob/master/src/scripting/scripting.h)); in Plasma 6
  `window.desktops` is a list ([KWin API](https://develop.kde.org/docs/plasma/kwin/api/)). KWin
  window rules (`kwinrulesrc`: `desktops`, `screen`, `position`, `acceptfocus`) are an alternative
  that needs no running agent, but they apply only when a window opens
  ([rulesettings.kcfg](https://github.com/KDE/kwin/blob/master/src/rulesettings.kcfg)).
- **Hyprland / Sway**: Hyprland's socket
  `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock`, but its dispatchers moved to a
  Lua syntax documented as "not guaranteed to be stable"
  ([wiki](https://github.com/hyprwm/hyprland-wiki/blob/main/content/configuring/core/dispatchers.md));
  whether `movetoworkspacesilent` still works is **UNVERIFIED**, which is why it waits. The
  `hyprland` crate is GPL-3.0+, so Treile would speak the socket itself. Sway:
  `$SWAYSOCK`, `[con_id=N] move container to workspace X`
  ([sway-ipc(7)](https://github.com/swaywm/sway/blob/master/sway/sway-ipc.7.scd)).
- **GNOME**: `Eval` locked behind unsafe mode since GNOME 41
  ([commit list](https://lists.gnome.org/archives/commits-list/2021-September/msg01051.html)); only a
  Shell extension can place windows.
- **macOS**: yabai needs SIP partly off to move windows between Spaces
  ([yabai wiki](https://github.com/koekeishiya/yabai/wiki/Disabling-System-Integrity-Protection));
  AeroSpace emulates workspaces instead ([AeroSpace](https://github.com/nikitabobko/AeroSpace)).
  Accessibility-API placement on displays is possible later; Spaces are not.
- **Tailscale in WSL2**: Tailscale recommends running it on the Windows host only; running it in
  both can break traffic (MTU 1280) ([Tailscale WSL2 doc](https://tailscale.com/kb/1295/install-windows-wsl2)).
  crowpc runs both today and crowpc-dev answers as its own node, so the design keeps that; if it
  ever breaks, the WSL agent is published by the Windows `tailscale serve` to WSL's forwarded
  localhost port instead (**UNVERIFIED** with mirrored networking). Q8.
- **Similar projects**, for comparison: Netdata (GPL-3.0, per-node metrics), Glances (LGPL-3.0,
  REST API), Komodo (GPL-3.0, Rust core with a per-server "periphery" agent), Uptime Kuma (MIT,
  external checks), Dockge (MIT, compose stacks), Portainer agent (Zlib, Docker API proxy). None
  places windows or yields to a game; Beszel is the closest for the watch part.

## 15. Risks

1. **Windows virtual-desktop COM on build 26300 (26H2).** The interface is undocumented and its
   IIDs change between builds; crowpc runs build 26300.9974, newer than the builds the libraries
   declare as tested (26200). One third-party report has VirtualDesktopAccessor working on 26300
   (§14), none of a break. Mitigation: probe at start, degraded read-only mode (§8), monitor placement still
   works, upgrade path is a winvd/VirtualDesktopAccessor update or our own IID table per build.
2. **Focus stealing.** Some moves can still activate a window (Windows may flash or switch desktop
   when moving the foreground window). Mitigation: never move the foreground window; retry on the
   next reconcile.
3. **Identity is per device, not per process** (D3, §10): any process on an allowed device can
   mutate, and on Windows/macOS a local process can also forge headers on loopback. Q5, Q9.
4. **Orca plugin API is Alpha**: worker process model is experimental and workers may be stopped
   at any time; manifest v2 and host API 1 are stable (plugin-authoring.md, Stability).
5. **WSL lifecycle**: the WSL VM stops when idle unless kept alive (crowpc has a "WSL dev keepalive"
   task); the Windows agent reports the WSL agent unreachable rather than starting WSL.

## 16. Open questions for the owner

- Q1. Which games should be in `games`, and should game mode also pause the Orca workers'
  Claude sessions on crowpc (Treile cannot today; it can only stop timers/tasks and tell agents via
  MCP)?
- Q2. Should game mode freeze running scrapes (resume later) or stop them (lose the session)?
- Q3. Are any fleet nodes tagged in Tailscale ACLs? Tagged nodes get no identity headers, which
  breaks peer calls.
- Q4. Does Orca accept an `http://127.0.0.1` MCP URL and offer it to agents on the remote Orca
  server (crowpc-dev runs `orca-serve`)? If not, the stdio fallback needs `treile` on PATH there.
- Q5. Is local header forgery on the Windows agent acceptable for v1 (limited to `control` tasks,
  game mode and window rules)? Recommendation: yes. `whois` (crate `tailscale-localapi`, plus a
  listener on the tailnet IP that refuses the node's own address) would cost a listener and a
  dependency and still name the device owner, so a local agent could reach a peer's serve URL
  instead (D3).
- Q6. Monitor layout of crowpc and the office tower, and which rect each agent window gets.
- Q7. Where does `fleet.toml` live (the crow-os KB, dotfiles, or this repo's `examples/`)?
- Q8. Keep Tailscale running inside WSL (works today, Tailscale advises against it), or publish
  the WSL agent through the Windows node?
- Q9. Who may mutate? Today: any process on any device of an `allow` login. To keep coding-agent
  hosts (crowpc-dev, the office tower) read-only, grant an app capability
  (`crow-rojas.github.io/treile` or similar, `{"control": true}`) only from the phone, the Mac and
  crowpc (game mode) in the tailnet ACL, and have serve forward it with `--accept-app-caps`. Small
  code (parse one JSON header), but it needs an ACL edit and Tailscale ≥ 1.92 on every node. v1 or
  later?
- Q10. Plugin directory listing with the plugin in `plugin/`: if the directory needs the manifest
  at the repository root, list it through the community catalog with `source.path`, or move the
  plugin to its own repository?
- Q11. Will any fleet machine be shared with other local users? If so, the loopback listener should
  not serve journal lines (an opt-in flag or no logs there).

## 17. Checks, problems and notifications

Treile watched only systemd units and Windows tasks, so a job that exits 0 while doing almost
nothing stayed green: a scraper read one page per session for a week and nothing turned red.
Checks let any program say how it is doing; problems turn everything into one list, judged once;
ntfy puts the dangerous ones on a phone.

**Checks, contract v1.** One file per check, `<dir>/<name>.json`:

```json
{"version": 1, "name": "scraper-a", "status": "ok", "summary": "read 20 pages",
 "at": "2026-12-02T16:50:00-03:00", "max_age_secs": 7200}
```

- `status` is `ok`, `warn` or `fail`; `summary` is one line for people (cut to 200 characters);
  `at` is when the writer checked, RFC 3339 with an offset; `max_age_secs` is how long the report
  holds. `name` must equal the file name without `.json`. Unknown fields are ignored.
- Writers write `.<name>.json.tmp` and rename it over `<name>.json`, so the agent never reads half
  a file. The agent ignores names starting with `.`, files not ending in `.json`, and names that
  match no `watch` glob. A check is retired by deleting its file.
- The idea is node_exporter's textfile collector (§14).

**Reading.** On each `/api/v1/machine`, off the async runtime (`spawn_blocking`), with the
safeguards of §10. Each file becomes a `CheckState`:

- A file that cannot be used (bad JSON, a missing field, another version, a name mismatch, a bad
  `at`, too large, a symlink, another owner) is `warn` with `error` saying which, never quoting it.
- A report older than `max_age_secs` is `fail` with summary `no report for <age>`, except while
  game mode is on on that machine: then it is `paused`, because game mode stops timers on purpose.
- Otherwise the reported status and summary, with `at` and `age_secs`.
- A directory that cannot be read goes to the machine's `errors`.

**Problems.** `treile-core::problems::assess` judges an `/api/v1/fleet` answer, with the rules and
keys the plugin used in 0.2 (`plugin/worker/health.ts`):

| Key | Severity | When |
| --- | --- | --- |
| `machine:<m>` | danger if `always_on`, else warning | the machine does not answer |
| `unit:<m>/<unit>` | danger | a unit failed |
| `missed:<m>/<timer>` | warning | an active timer's next run is more than 5 minutes past |
| `check:<m>/<name>` | danger for `fail`, warning for `warn` | `paused` and `ok` are no problem |
| `partial:<m>:<error>` | warning | the machine reported an error reading its state |
| `game:<m>` | warning | game mode is on there |

**Notifications.** The `[notify].machine` agent judges the fleet every 60 s and runs the plugin's
`alertStep` on the danger problems: a problem notifies when it appears, unless the same key was
notified within the hour. The alerts are written to `notify.json` next to game mode's state file
(tmp and rename) before anything is sent, so a restart cannot notify twice. Each new problem is
one `POST <ntfy_url>/<topic>` with `X-Title`, `X-Priority: high` and
`X-Sequence-ID: treile-<16 hex of the key's SHA-256>`; with `token_file`, an
`Authorization: Bearer` header. When a notified problem clears, a `low` priority "Resolved: …"
message goes out under the same sequence ID, which replaces the first on Android and the web app
(on iOS it may arrive as a new message, §14). A problem on a machine that stopped answering is
unknown, not cleared, so it stays open. Requests time out after 10 s; failures are logged with the
sequence ID, never the topic.
