// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! `treile agent`: serve this machine on the local and tailnet listeners.
//!
//! Linux serves systemd, the journal, Docker and window rules; Windows serves scheduled tasks,
//! window rules and game detection (plan task 7); macOS serves metrics and the fleet.

use std::net::{Ipv4Addr, SocketAddr};
use std::sync::Arc;

use treile_core::allowlist::Allowlist;
use treile_core::backend::Backend;
use treile_core::config::{Fleet, Os, Selected};

use crate::metrics::Collector;
use crate::peers::{self, PeerClient};
use crate::server::{self, App, LocalGuard, TailnetGuard};

#[cfg(target_os = "linux")]
fn make_backend(m: &treile_core::config::Machine) -> treile_linux::LinuxBackend {
    treile_linux::LinuxBackend::new(m.systemd.as_ref(), m.docker.as_ref(), m.windows.as_ref())
        .with_game_mode(m.game_mode.as_ref())
}

#[cfg(windows)]
fn make_backend(m: &treile_core::config::Machine) -> treile_windows::WindowsBackend {
    windows_backend(m)
}

#[cfg(not(any(target_os = "linux", windows)))]
fn make_backend(_m: &treile_core::config::Machine) -> crate::basic::MetricsOnly {
    crate::basic::MetricsOnly
}

/// `treile windows`: the windows the rules see and the rule each matches, once, moving nothing.
/// A dry run to check the rules before the agent applies them.
pub async fn list_windows(selected: Selected<'_>) -> Result<String, String> {
    let backend = make_backend(selected.machine);
    match backend.windows().await {
        None => Err(format!("[machines.{}] has no window rules", selected.name)),
        Some(Ok(report)) => Ok(serde_json::to_string_pretty(&report).expect("report serializes")),
        Some(Err(e)) => Err(e),
    }
}

pub async fn run(fleet: &Fleet, selected: Selected<'_>) -> Result<(), String> {
    let m = selected.machine;
    if m.os != Os::current() {
        return Err(format!(
            "[machines.{}] is os {}, this agent runs on {}",
            selected.name,
            m.os,
            Os::current()
        ));
    }
    let backend = make_backend(m);
    let allow = m
        .systemd
        .as_ref()
        .map(|s| Allowlist {
            watch: s.watch.clone(),
            control: s.control.clone(),
        })
        .unwrap_or_default();
    let app = Arc::new(App {
        config_sha256: crate::server::config_sha256(fleet),
        backend,
        name: selected.name.to_owned(),
        os: m.os,
        url: m.url.clone(),
        allow,
        metrics: Collector::new(),
        peers: peers::from_config(fleet, selected.name),
        peer_client: PeerClient::new()?,
        tasks: m.tasks.clone(),
        checks: m.checks.clone(),
        always_on: fleet
            .machines
            .iter()
            .filter(|(_, m)| m.always_on)
            .map(|(name, _)| name.clone())
            .collect(),
        game: crate::game::Game::from_config(
            fleet,
            selected.name,
            PeerClient::new()?,
            &crate::game::state_dir(),
        )
        .map(Arc::new),
    });
    if let Some(game) = &app.game {
        tracing::info!(role = ?game.role, "game mode");
        tokio::spawn(crate::game::run(app.clone()));
    }
    if let Some(n) = fleet.notify.as_ref().filter(|n| n.machine == selected.name) {
        tracing::info!("notify: this agent publishes the fleet's problems to ntfy");
        tokio::spawn(crate::notify::run(
            app.clone(),
            n.clone(),
            crate::game::state_dir().join(crate::notify::STATE_FILE),
        ));
    }
    #[cfg(target_os = "linux")]
    if app.backend.has_window_rules() {
        tokio::spawn(window_rules(app.clone()));
    }
    #[cfg(windows)]
    if app.backend.has_window_rules() {
        tokio::spawn(windows_window_rules(app.clone()));
    }
    serve(fleet, selected, app).await
}

/// How often window rules are applied on Linux. A pass is a handful of X requests (or one KWin
/// script), so it polls instead of following window events; spec §8's 30 s reconcile is the
/// upper bound, this keeps a new agent window on the wrong desktop for at most a few seconds.
#[cfg(target_os = "linux")]
const WINDOW_PASS: std::time::Duration = std::time::Duration::from_secs(5);

/// Applies `[windows]` rules forever (plan task 10). Changes and errors go to the log; the
/// latest outcome is `window_rules` in `/api/v1/health`.
#[cfg(target_os = "linux")]
async fn window_rules(app: Arc<App<treile_linux::LinuxBackend>>) {
    let mut tick = tokio::time::interval(WINDOW_PASS);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_error = String::new();
    loop {
        tick.tick().await;
        match app.backend.window_pass().await {
            None => return,
            Some(Ok(report)) => {
                for change in &report.changes {
                    tracing::info!(backend = report.backend, "window rule: {change}");
                }
                for e in &report.errors {
                    tracing::warn!(backend = report.backend, "window rule: {e}");
                }
                last_error.clear();
            }
            // The same error (no session yet, ...) is logged once until it changes.
            Some(Err(e)) if e != last_error => {
                tracing::warn!("window rules: {e}");
                last_error = e;
            }
            Some(Err(_)) => {}
        }
    }
}

/// The Windows backend. Virtual desktop moves use winvd only after `treile desktops-probe`
/// succeeded in a child process: on a Windows build winvd does not know, its calls may crash
/// instead of failing (spec §15 risk 1), and a crash must not take the agent down.
#[cfg(windows)]
fn windows_backend(m: &treile_core::config::Machine) -> treile_windows::WindowsBackend {
    use treile_windows::vdesk::{ReadOnly, VirtualDesktops, Winvd};

    treile_windows::init_process();
    // Window rules and game detection need the owner's desktop (spec §7); started as a service
    // or over SSH they would see a fake 1024x768 display and no real windows.
    let session = treile_windows::wins::interactive_session();
    if let Err(e) = &session {
        tracing::warn!("window rules and game detection will not work: {e}");
    }
    let wants_desktops = m
        .windows
        .as_ref()
        .is_some_and(|w| w.rules.iter().any(|r| r.desktop.is_some()));
    let (desktops, reason): (Arc<dyn VirtualDesktops>, Option<String>) = if let Err(e) = session {
        (Arc::new(ReadOnly { reason: e.clone() }), Some(e))
    } else if !wants_desktops {
        (
            Arc::new(ReadOnly {
                reason: "no rule names a desktop".into(),
            }),
            None,
        )
    } else {
        match probe_desktops() {
            Ok(probe) => {
                tracing::info!(
                    build = probe.build,
                    desktops = probe.desktops,
                    "virtual desktops: winvd works"
                );
                (Arc::new(Winvd), None)
            }
            Err(e) => {
                tracing::warn!("virtual desktops degraded, monitor placement only: {e}");
                (Arc::new(ReadOnly { reason: e.clone() }), Some(e))
            }
        }
    };
    treile_windows::WindowsBackend::new(
        m.tasks.as_ref(),
        m.game_mode.as_ref(),
        m.windows.as_ref(),
        desktops,
        reason,
    )
}

/// Runs `treile desktops-probe` and reads its answer; a crash, a hang (15 s) or an error means
/// winvd does not support this build.
#[cfg(windows)]
fn probe_desktops() -> Result<treile_windows::vdesk::ProbeResult, String> {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    let build = treile_windows::vdesk::windows_build();
    let exe = std::env::current_exe().map_err(|e| format!("cannot find our own binary: {e}"))?;
    let mut child = Command::new(exe)
        .arg("desktops-probe")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start the desktop probe: {e}"))?;
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if start.elapsed() > Duration::from_secs(15) => {
                let _ = child.kill();
                return Err(format!("winvd probe hung on build {build}"));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(e) => return Err(format!("desktop probe: {e}")),
        }
    };
    let out = child
        .wait_with_output()
        .map_err(|e| format!("desktop probe: {e}"))?;
    if !status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let err = err.trim();
        return Err(if err.is_empty() {
            format!("winvd probe died ({status}) on build {build}")
        } else {
            err.to_owned()
        });
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("desktop probe answer: {e}"))
}

/// Applies `[windows]` rules on Windows: right after a window appears or renames (WinEvent hook,
/// debounced 300 ms) and every 30 s (spec §8).
#[cfg(windows)]
async fn windows_window_rules(app: Arc<App<treile_windows::WindowsBackend>>) {
    use std::time::Duration;
    let wake = app.backend.window_events();
    let mut last_error = String::new();
    loop {
        match app.backend.window_pass().await {
            None => return,
            Some(Ok(report)) => {
                for change in &report.changes {
                    tracing::info!(backend = report.backend, "window rule: {change}");
                }
                for e in &report.errors {
                    tracing::warn!(backend = report.backend, "window rule: {e}");
                }
                last_error.clear();
            }
            Some(Err(e)) if e != last_error => {
                tracing::warn!("window rules: {e}");
                last_error = e;
            }
            Some(Err(_)) => {}
        }
        tokio::select! {
            () = wake.notified() => tokio::time::sleep(Duration::from_millis(300)).await,
            () = tokio::time::sleep(Duration::from_secs(30)) => {}
        }
    }
}

async fn serve<B: Backend>(
    fleet: &Fleet,
    selected: Selected<'_>,
    app: Arc<App<B>>,
) -> Result<(), String> {
    let port = selected.machine.port(&fleet.auth);
    let local = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
        .await
        .map_err(|e| format!("cannot listen on 127.0.0.1:{port}: {e}"))?;
    let (tailnet, at, _cleanup) = tailnet::bind(port).await?;
    tracing::info!(
        machine = selected.name,
        %port,
        tailnet = at,
        peers = app.peers.len(),
        "treile agent listening"
    );

    let local_app = server::local_router(app.clone(), LocalGuard { port });
    let tailnet_app = server::tailnet_router(
        app,
        TailnetGuard::from_url(&selected.machine.url, fleet.auth.allow.clone()),
    );
    tokio::select! {
        r = axum::serve(local, local_app) => r.map_err(|e| format!("local listener: {e}")),
        r = axum::serve(tailnet, tailnet_app) => r.map_err(|e| format!("tailnet listener: {e}")),
        () = shutdown() => Ok(()),
    }
}

/// Removes the tailnet socket when the agent stops.
struct Cleanup(Option<std::path::PathBuf>);

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(path) = &self.0 {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// The tailnet listener (spec §10): on Linux a root-only Unix socket that `tailscale serve`
/// proxies to; elsewhere `127.0.0.1:<port+1>`, where a local process could forge the identity
/// header (spec Q5). Only the socket's directory or the port is configurable, never an address.
#[cfg(target_os = "linux")]
mod tailnet {
    use std::path::{Path, PathBuf};

    use super::Cleanup;

    pub async fn bind(_port: u16) -> Result<(tokio::net::UnixListener, String, Cleanup), String> {
        let path = socket_path();
        let listener = bind_private_socket(&path)?;
        Ok((listener, path.display().to_string(), Cleanup(Some(path))))
    }

    /// Where the tailnet socket goes: systemd's `$RUNTIME_DIRECTORY` (`RuntimeDirectory=treile`),
    /// else `/run/treile`.
    fn socket_path() -> PathBuf {
        let dir = std::env::var("RUNTIME_DIRECTORY")
            .ok()
            .and_then(|d| d.split(':').next().map(str::to_owned))
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "/run/treile".to_owned());
        PathBuf::from(dir).join("tailnet.sock")
    }

    /// Binds a Unix socket that only our user (root, in production) can connect to: bound under
    /// a temporary name, chmod 0600, then renamed into place, so it is never reachable with
    /// looser permissions. A stale socket from a previous run is replaced.
    pub fn bind_private_socket(path: &Path) -> Result<tokio::net::UnixListener, String> {
        use std::os::unix::fs::{FileTypeExt, PermissionsExt};

        let tmp = path.with_extension(format!("sock.{}", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        let listener = tokio::net::UnixListener::bind(&tmp)
            .map_err(|e| format!("cannot bind {}: {e}", tmp.display()))?;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot chmod {}: {e}", tmp.display()))?;
        if let Ok(meta) = std::fs::symlink_metadata(path)
            && !meta.file_type().is_socket()
        {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("{} exists and is not a socket", path.display()));
        }
        std::fs::rename(&tmp, path)
            .map_err(|e| format!("cannot move the socket to {}: {e}", path.display()))?;
        Ok(listener)
    }
}

#[cfg(not(target_os = "linux"))]
mod tailnet {
    use std::net::{Ipv4Addr, SocketAddr};

    use super::Cleanup;

    pub async fn bind(port: u16) -> Result<(tokio::net::TcpListener, String, Cleanup), String> {
        let port = port
            .checked_add(1)
            .ok_or("[auth].port 65535 leaves no port for the tailnet listener")?;
        let listener = tokio::net::TcpListener::bind(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
            .await
            .map_err(|e| format!("cannot listen on 127.0.0.1:{port}: {e}"))?;
        Ok((listener, format!("127.0.0.1:{port}"), Cleanup(None)))
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) use tailnet::bind_private_socket;

async fn shutdown() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).expect("SIGTERM handler");
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
    }
    #[cfg(not(unix))]
    let _ = tokio::signal::ctrl_c().await;
    tracing::info!("shutting down");
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn private_socket_is_0600_and_replaces_a_stale_one() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("treile-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tailnet.sock");
        let first = super::bind_private_socket(&path).unwrap();
        drop(first);
        let _second = super::bind_private_socket(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        std::fs::write(dir.join("file"), "x").unwrap();
        assert!(super::bind_private_socket(&dir.join("file")).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
