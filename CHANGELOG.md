# Changelog

All notable changes to Spyhop are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and Spyhop uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.0] - 2026-12-06

### Added

- **Health checks.** `[machines.x.checks]` names a directory where any program writes one
  `<name>.json` report per check (`ok`, `warn` or `fail`, a summary, when, and how long it holds;
  spec §17). The agent reads them on every `/api/v1/machine`: a report that goes stale fails, or
  shows as paused while game mode is on. A job that exits 0 but does nothing useful can now turn
  the light red.
- **Problems judged once.** `/api/v1/fleet` carries `problems` (`danger` or `warning`), with the
  plugin's rules moved into the agent plus checks. The plugin, the phone page and the MCP
  `fleet_status` show them; with a 0.2 agent the plugin and the page keep their own rules.
- **`always_on`.** An unreachable machine is a danger only when it is marked `always_on`; any
  other is a warning, so a sleeping laptop does not page.
- **Phone notifications through ntfy.** `[notify]` names one agent that publishes each new danger
  problem to an ntfy topic (1-hour cooldown, as the plugin's notifications) and a "Resolved"
  message under the same sequence ID when it clears. The topic is read from a file and never
  logged or served (spec §10).

### Changed

- Examples, docs and tests use generic names (`scraper-*`, `ci-runner`, "Browser task"), and the
  example no longer puts a browser task in `control` or `pause_tasks`: ending a task ends every
  process with the task's program path, every window of that browser.
- Upgrade every agent before adding `always_on`, `checks` or `[notify]` to `fleet.toml`: 0.2
  agents refuse unknown fields.

## [0.2.3] - 2026-12-04

### Fixed

- **Windows: 0.2.2's agent could exit right after starting.** It watched the `conhost.exe` that
  started it and exited with it, on the belief that conhost runs as long as the program. Measured
  on crowpc, `conhost --headless` starts the program and exits at once with 0: the task shows
  Ready and the program runs on as an orphan. An agent that saw its conhost still alive at start
  would exit a moment later. The watch is gone.
- **Windows: ending a task ends its program.** Because the program is an orphan, Task
  Scheduler's Stop has nothing to stop. Ending a task now also ends the processes whose image is
  the task's program (the action's path, or the program after `conhost --headless`), so game
  mode's paused tasks really pause. 0.2.2 looked for the program among conhost's children, which
  are already gone.

### Changed

- The Windows install guide has an upgrade section: stop the task, then end `treile.exe` itself
  before replacing it.

## [0.2.2] - 2026-12-04

### Fixed

- **Windows: stopping a task stops its program** (incomplete; see 0.2.3, which also removes the
  agent's conhost watch added here).
- **Game mode keeps a restore that failed.** A unit that could not be resumed (the user bus
  down, say) was forgotten and stayed stopped for good; it now stays recorded, in memory and in
  the state file, and is retried on the next tick.
- **Window rules place the foreground window when it is on another virtual desktop.** The
  window in use is skipped so nothing moves under the person's hand; a window left in front on a
  desktop nobody is looking at is not in use. A foreground change also triggers a pass now, and
  title changes of child windows no longer do.

### Added

- `treile check` and the agent reject an empty `[auth].allow`, which made every tailnet request
  answer 403.
- Each machine reports a hash of its parsed `fleet.toml` in `/api/v1/machine`
  (`config_sha256`), and the fleet view adds an error to a peer whose config differs, so hand
  copies that drift apart show up.

## [0.2.1] - 2026-12-04

### Changed

- A window rule whose `monitor` is not connected places the window on the next lower display
  that is (2 falls back to 1, 3 to 2), instead of logging an error and leaving it where it was.
  Windows and Linux.

## [0.2.0] - 2026-12-03

### Changed

- **Spyhop is now Treile**, because another Orca community plugin is called Spyhop. Everything
  changes with the name, so an installed agent has to be moved by hand (the install guides say
  how):
  - the binary is `treile`, and the crates are `treile-*`;
  - the config lives in `/etc/treile/fleet.toml`, `%ProgramData%\Treile\fleet.toml` or
    `~/Library/Application Support/Treile/fleet.toml`;
  - the service is `treile.service`, the macOS LaunchAgent `io.github.crow-rojas.treile`, and the
    Windows task "Treile agent";
  - the environment variables are `TREILE_*`;
  - the Orca plugin id is `crow-rojas.treile` (its settings start empty) and the MCP server is
    named `treile`;
  - the repository is `crow-rojas/treile`.
- The icon and logo show a queltehue in place of the whale.

### Added

- Window rules match `aumid`, a regex on the window's AppUserModelID (Windows). Chrome gives every
  window of a profile the same one (`Chrome.UserData.Profile8` for `Profile 8`), so a rule now
  catches all of a profile's windows, including the unnamed ones its extensions or a second launch
  open, which a title rule missed. `/api/v1/windows` and `spyhop windows` list each window's
  `aumid`.

## [0.1.1] - 2026-12-03

The first release the release workflow publishes by itself.

### Fixed

- A restarted plugin worker no longer refuses log and restart requests from an open panel with
  "unknown machine": it polls once first.

### Added

- The Spyhop icon and logo (`assets/`): in the README, as the phone page's favicon and home
  screen icon, as the Orca plugin's icon, and in `spyhop.exe`.
- macOS install guide with a per-user LaunchAgent (no sudo). On macOS the default config is
  `~/Library/Application Support/Spyhop/fleet.toml`.
- Community files: contributing guide, Contributor Covenant code of conduct, security policy
  (GitHub private vulnerability reporting), issue and pull request templates, and this changelog.
- GitHub artifact attestations: every release archive has signed build provenance, checkable with
  `gh attestation verify <file> --repo crow-rojas/spyhop`.

### Changed

- The Orca panel is redesigned for the sidebar (320-400 px): fleet, machine and unit views with
  back buttons, problems first, a service and its timer as one row with next and last run, and
  logs in the unit's detail (short times, ERR/WARN tags, a Wrap switch). See
  `docs/panel-design.md`.
- On macOS the agent also matches its section by `scutil --get LocalHostName` when the host name
  is an IP address, which macOS reports when no host name is set.
- The aarch64 macOS binary is cross-compiled on GitHub's Intel macOS runner.
- The release workflow's token is read-only, except in the jobs that create and announce the
  release, and it creates the release on the pushed tag. Dependabot proposes weekly updates for
  crates and GitHub Actions.
- The README has a quickstart with the installer one-liners.

## [0.1.0] - 2026-12-03

The first version: one agent per machine, an Orca plugin and a phone page. Its GitHub Release was
created by hand from the workflow's artifacts: the arm64 macOS runner was hard to get, and the
release step failed with a 403, which 0.1.1 fixes.

### Added

- `fleet.toml`, one file for every machine, and `spyhop check`, which validates it.
- The agent on Linux and WSL2 (macOS: metrics only): systemd units and timers, their journal, Docker containers, and
  CPU, memory and disk. It is read on `127.0.0.1:7307`, and published on the tailnet through
  `tailscale serve`, with the caller's Tailscale login checked against `[auth].allow`.
- Start, stop and restart for the units listed in `control`, on the tailnet listener only.
- Fleet fan-out: every agent answers `/api/v1/fleet` for itself and its peers.
- The Windows agent, run in the owner's session: scheduled tasks by exact name (run and end
  for those in `control`), metrics, and window rules that keep agents' browser windows on their
  virtual desktop and monitor without taking focus. `spyhop displays` lists monitors as Windows
  numbers them.
- Window rules on Linux (X11; KWin not yet verified), and `spyhop windows`, a dry run of the
  rules.
- Game mode, detected on Windows: it stops or freezes the units `fleet.toml` names on every
  machine, and restores exactly what it changed, even after a crash.
- The Orca plugin: a sidebar panel per machine with units, timers and logs, a Restart button, a
  status bar light with desktop notifications, and game mode commands.
- An MCP server for coding agents (`fleet_status`, `unit_status`, `unit_logs`), read-only.
- The phone page at `/`, which shows the fleet and toggles game mode.
- Release archives for Linux, macOS and Windows, with shell and PowerShell installers, built with
  dist. `spyhop.exe` carries its product name and version, and a
  [code signing policy](docs/code-signing-policy.md) prepares Windows signing through SignPath.

[0.2.0]: https://github.com/crow-rojas/treile/releases/tag/v0.2.0
[0.1.1]: https://github.com/crow-rojas/treile/releases/tag/v0.1.1
[0.1.0]: https://github.com/crow-rojas/treile/tree/v0.1.0
