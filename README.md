<h1>
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo-dark.svg">
    <img src="assets/logo.svg" alt="Treile" height="72">
  </picture>
</h1>

Watch over and arrange the machines your coding agents run on.

*Treile* (TRAY-leh) is what Chileans call the southern lapwing, or queltehue: the bird that keeps
watch over a yard and shrieks when anyone comes near. Treile was called Spyhop until 0.2.0.

Treile is a small Rust agent you run on each machine (Linux, WSL2, Windows, macOS) plus an
[Orca](https://github.com/stablyai/orca) plugin that shows them all in one place. The agent
reports systemd services and timers, their journal, Docker containers and CPU/memory; restarts
the units you allow; keeps the agents' browser windows on the virtual desktop and monitor you
assign them without stealing focus; and pauses heavy agent work while you play a game. It is
reached over your Tailscale tailnet, so it has no login of its own: any device you own on the
tailnet can read it and use the few actions `fleet.toml` allows (see the spec's security section).

One file, `fleet.toml`, describes every machine.

**Status: early.** `treile check` validates `fleet.toml` (see [examples/fleet.toml](examples/fleet.toml)). The
agent on Linux serves systemd units, their journal, Docker containers and metrics, and starts,
stops and restarts the units in `control` through its tailnet URL; on Windows it serves scheduled
tasks, metrics and window rules, on macOS metrics only; every agent answers `/api/v1/fleet` for itself and its peers. Any program can report a health
check by writing a small JSON file the agent reads, and one agent can send the fleet's problems to
your phone through [ntfy](https://ntfy.sh). The MCP tools are read-only. Read [docs/spec.md](docs/spec.md) for the
design and [docs/plan.md](docs/plan.md) for the build order.

## Quickstart

```sh
curl --proto '=https' --tlsv1.2 -LsSf https://github.com/crow-rojas/treile/releases/latest/download/treile-installer.sh | sh
# Windows: powershell -ExecutionPolicy Bypass -c "irm https://github.com/crow-rojas/treile/releases/latest/download/treile-installer.ps1 | iex"
treile check --config fleet.toml   # start from examples/fleet.toml
```

The installers put `treile` in `~/.local/bin` and install no service. To run it at boot or log on
and publish it on your tailnet, follow [Linux and WSL2](docs/install-linux.md),
[Windows](docs/install-windows.md) or [macOS](docs/install-macos.md). Then load the Orca plugin
([plugin/README.md](plugin/README.md)). To build from source: `cargo build --release -p treile`
([CONTRIBUTING.md](CONTRIBUTING.md)); [docs/release.md](docs/release.md) is the release checklist.

<p align="center"><img src="assets/screenshots/panel.gif" width="340" alt="The Treile panel in Orca: the fleet, one machine's timers and services, and a failed unit with its log"></p>

### Why the plugin shows "Full access"

Orca labels the plugin **Full access** because it is a `trusted-worker` plugin: besides its panel
it has a worker, a Node process that runs as you, and Orca asks you to approve it once on
install. Treile needs the worker because Orca panels have no network of their own. The worker
polls your agent's URL, answers the panel, sets the status bar light and sends desktop
notifications. It asks only for its own settings and storage, notifications, and one MCP server
(`http://127.0.0.1:7307/mcp`). It talks only to your own agents: the Agent URL you set, and the
tailnet URLs of the machines that agent lists. Its source is plain TypeScript in
[plugin/worker](plugin/worker), with no build step and no minified code.

Treile borrows proven approaches from [Beszel](https://github.com/henrygd/beszel),
[VirtualDesktopAccessor](https://github.com/Ciantic/VirtualDesktopAccessor) and others; the spec
credits each one where it is used.

## Code signing policy

Windows releases are to be signed through SignPath Foundation's free program for open-source
projects (not signed yet): free code signing provided by
[SignPath.io](https://about.signpath.io), certificate by [SignPath Foundation](https://signpath.org).
The [code signing policy](docs/code-signing-policy.md) says what is signed, who approves each
release, and what Treile sends over the network (only to the machines you list).

License: [MIT](LICENSE).
