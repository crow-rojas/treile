// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! The `treile` binary: `treile check`, `treile agent` and `treile mcp`.

mod agent;
#[cfg(not(any(target_os = "linux", windows)))]
mod basic;
mod checks;
mod game;
mod mcp;
mod metrics;
mod notify;
mod peers;
mod server;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{Parser, Subcommand};
use treile_core::config::{Fleet, Os, Selected, SelectedBy};

#[derive(Parser)]
#[command(
    version,
    about = "Watch over and arrange the machines your coding agents run on"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Args)]
struct ConfigArgs {
    /// Path to fleet.toml [default: $TREILE_CONFIG, else the platform path]
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
    /// Machine section to use [default: the machine of this OS whose host name matches]
    #[arg(long, value_name = "NAME")]
    machine: Option<String>,
}

#[derive(Subcommand)]
enum Command {
    /// Validate fleet.toml and print the resolved section for this machine.
    Check(ConfigArgs),
    /// Windows: try the virtual desktop calls in this process and print what they saw. The agent
    /// runs it as a child process before trusting winvd (spec §15 risk 1).
    #[command(hide = true)]
    DesktopsProbe,
    /// Run the agent: serve this machine on 127.0.0.1:<port> and the tailnet socket.
    Agent(ConfigArgs),
    /// Print the windows the rules see and the rule each matches, without moving anything.
    Windows(ConfigArgs),
    /// List the displays as the OS numbers them: what `monitor = N` in a window rule means.
    Displays {
        /// Print JSON instead of a table.
        #[arg(long)]
        json: bool,
    },
    /// Serve the read-only MCP tools on stdin/stdout, reading the local agent.
    Mcp(McpArgs),
}

#[derive(clap::Args)]
struct McpArgs {
    /// The local agent's port [default: [auth].port of fleet.toml if readable, else 7307]
    #[arg(long)]
    port: Option<u16>,
    /// Path to fleet.toml, read only for the port [default: $TREILE_CONFIG, else the platform path]
    #[arg(long, value_name = "PATH")]
    config: Option<PathBuf>,
}

fn main() -> ExitCode {
    match Cli::parse().command {
        Command::Check(args) => check(&args),
        Command::DesktopsProbe => desktops_probe(),
        Command::Agent(args) => agent(&args),
        Command::Windows(args) => windows(&args),
        Command::Displays { json } => displays(json),
        Command::Mcp(args) => mcp(&args),
    }
}

/// stdout carries the MCP protocol, so logs go to stderr and only warnings by default.
fn mcp(args: &McpArgs) -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("TREILE_LOG")
                .unwrap_or_else(|_| "warn".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let port = args.port.unwrap_or_else(|| {
        let path = args
            .config
            .clone()
            .or_else(|| std::env::var_os("TREILE_CONFIG").map(PathBuf::from))
            .unwrap_or_else(default_config_path);
        let Ok(fleet) = Fleet::load(&path) else {
            return treile_core::config::DEFAULT_PORT;
        };
        // This machine's port when its section can be picked by host name.
        let hostname = gethostname::gethostname().to_string_lossy().into_owned();
        pick(&fleet, None, &hostname).map_or(fleet.auth.port, |(s, _)| s.machine.port(&fleet.auth))
    });
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    match runtime.block_on(mcp::serve_stdio(port)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

/// Where the agent looks for the file when neither `--config` nor `TREILE_CONFIG` is set.
fn default_config_path() -> PathBuf {
    if cfg!(windows) {
        let base = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
        PathBuf::from(base).join("Treile").join("fleet.toml")
    } else if cfg!(target_os = "macos") {
        // A per-user LaunchAgent with no sudo (docs/install-macos.md).
        let home = std::env::var_os("HOME").unwrap_or_default();
        PathBuf::from(home).join("Library/Application Support/Treile/fleet.toml")
    } else {
        PathBuf::from("/etc/treile/fleet.toml")
    }
}

/// Loads the file and picks this machine's section; errors are printed and become `None`.
fn load(args: &ConfigArgs) -> Option<(PathBuf, Fleet, String)> {
    let path = args
        .config
        .clone()
        .or_else(|| std::env::var_os("TREILE_CONFIG").map(PathBuf::from))
        .unwrap_or_else(default_config_path);
    match Fleet::load(&path) {
        Ok(fleet) => Some((
            path,
            fleet,
            gethostname::gethostname().to_string_lossy().into_owned(),
        )),
        Err(e) => {
            eprintln!("{}: {e}", path.display());
            None
        }
    }
}

/// The names this machine may be picked by: its host name and, on macOS, its Bonjour
/// `LocalHostName` (what the Tailscale node name comes from). macOS reports its host name as an
/// IP address when none is set (seen on the worked example's Mac, `192.168.1.104`).
fn host_candidates(hostname: &str) -> Vec<String> {
    let mut names = vec![hostname.to_owned()];
    if cfg!(target_os = "macos")
        && let Ok(out) = std::process::Command::new("scutil")
            .args(["--get", "LocalHostName"])
            .output()
        && out.status.success()
    {
        let name = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// This machine's section and the host name that picked it (`None` for `--machine`).
fn pick<'a>(
    fleet: &'a Fleet,
    machine: Option<&'a str>,
    hostname: &str,
) -> Result<(Selected<'a>, Option<String>), String> {
    if machine.is_some() {
        return fleet
            .select(machine, hostname, Os::current())
            .map(|s| (s, None));
    }
    let names = host_candidates(hostname);
    let mut first_error = None;
    for name in &names {
        match fleet.select(None, name, Os::current()) {
            Ok(s) => return Ok((s, Some(name.clone()))),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    let e = first_error.unwrap_or_default();
    Err(if names.len() > 1 {
        format!("{e} (also tried {:?})", &names[1..])
    } else {
        e
    })
}

fn select<'a>(
    path: &std::path::Path,
    fleet: &'a Fleet,
    args: &'a ConfigArgs,
    hostname: &str,
) -> Option<Selected<'a>> {
    pick(fleet, args.machine.as_deref(), hostname)
        .map(|(s, _)| s)
        .map_err(|e| eprintln!("{}: valid, but {e}", path.display()))
        .ok()
}

fn check(args: &ConfigArgs) -> ExitCode {
    let Some((path, fleet, hostname)) = load(args) else {
        return ExitCode::FAILURE;
    };
    let Some(selected) = select(&path, &fleet, args, &hostname) else {
        return ExitCode::FAILURE;
    };
    let by = match selected.by {
        SelectedBy::Flag => "--machine".to_owned(),
        SelectedBy::Hostname => {
            let name = pick(&fleet, None, &hostname)
                .ok()
                .and_then(|(_, n)| n)
                .unwrap_or(hostname.clone());
            format!("host name {name:?}")
        }
    };
    println!(
        "{}: ok, {} machine(s)",
        path.display(),
        fleet.machines.len()
    );
    println!("# picked by {by}");
    // Only this machine's section: `[auth].allow` logins are not printed.
    let section = toml::Table::try_from(selected.machine).expect("a validated machine serializes");
    let mut machines = toml::Table::new();
    machines.insert(selected.name.to_owned(), section.into());
    let mut table = toml::Table::new();
    // `[notify]` holds file paths, never the topic, so it is printed on the machine that sends.
    if let Some(n) = fleet.notify.as_ref().filter(|n| n.machine == selected.name) {
        table.insert(
            "notify".into(),
            toml::Table::try_from(n).expect("notify serializes").into(),
        );
    }
    table.insert("machines".into(), machines.into());
    print!("{}", toml::to_string(&table).expect("a table serializes"));
    ExitCode::SUCCESS
}

fn agent(args: &ConfigArgs) -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_env("TREILE_LOG")
                .unwrap_or_else(|_| "info".into()),
        )
        .with_writer(std::io::stderr)
        .init();
    let Some((path, fleet, hostname)) = load(args) else {
        return ExitCode::FAILURE;
    };
    let Some(selected) = select(&path, &fleet, args, &hostname) else {
        return ExitCode::FAILURE;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    match runtime.block_on(agent::run(&fleet, selected)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            tracing::error!("{e}");
            ExitCode::FAILURE
        }
    }
}

fn displays(json: bool) -> ExitCode {
    let list = match read_displays() {
        Ok(list) => list,
        Err(e) => {
            eprintln!("treile displays: {e}");
            return ExitCode::FAILURE;
        }
    };
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&list).expect("displays serialize")
        );
        return ExitCode::SUCCESS;
    }
    let area = |a: treile_core::windows::Area| format!("{}x{} at {},{}", a.w, a.h, a.x, a.y);
    println!(
        "{:<8} {:<16} {:<8} {:<24} {:<24} scale",
        "monitor", "name", "primary", "bounds", "work area"
    );
    for d in &list {
        let scale = d
            .scale
            .map_or("-".to_owned(), |s| format!("{:.0} %", s * 100.0));
        let primary = if d.primary { "yes" } else { "" };
        println!(
            "{:<8} {:<16} {:<8} {:<24} {:<24} {scale}",
            d.number,
            d.name,
            primary,
            area(d.bounds),
            area(d.work)
        );
    }
    ExitCode::SUCCESS
}

#[cfg(windows)]
fn read_displays() -> Result<Vec<treile_core::windows::DisplayInfo>, String> {
    treile_windows::wins::displays()
}

/// X11 only: the display in `DISPLAY` (with `XAUTHORITY`), as the person's session sets them.
#[cfg(target_os = "linux")]
fn read_displays() -> Result<Vec<treile_core::windows::DisplayInfo>, String> {
    let display = std::env::var("DISPLAY")
        .ok()
        .filter(|d| !d.is_empty())
        .ok_or_else(|| {
            if std::env::var_os("WAYLAND_DISPLAY").is_some() {
                "a Wayland session without DISPLAY: only X11 can be listed so far".to_owned()
            } else {
                "no DISPLAY: run it in the desktop session (a terminal on that screen)".to_owned()
            }
        })?;
    let x = treile_linux::x11::X11::connect(&treile_linux::x11::Display {
        display,
        xauthority: std::env::var("XAUTHORITY").ok().filter(|v| !v.is_empty()),
    })?;
    x.displays()
}

#[cfg(not(any(windows, target_os = "linux")))]
fn read_displays() -> Result<Vec<treile_core::windows::DisplayInfo>, String> {
    Err("window placement on macOS is not supported (spec §11)".into())
}

fn windows(args: &ConfigArgs) -> ExitCode {
    let Some((path, fleet, hostname)) = load(args) else {
        return ExitCode::FAILURE;
    };
    let Some(selected) = select(&path, &fleet, args, &hostname) else {
        return ExitCode::FAILURE;
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("tokio runtime");
    match runtime.block_on(agent::list_windows(selected)) {
        Ok(json) => {
            println!("{json}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn desktops_probe() -> ExitCode {
    match treile_windows::vdesk::probe() {
        Ok(result) => {
            println!(
                "{}",
                serde_json::to_string(&result).expect("probe result serializes")
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(not(windows))]
fn desktops_probe() -> ExitCode {
    eprintln!("desktops-probe is for Windows agents");
    ExitCode::FAILURE
}
