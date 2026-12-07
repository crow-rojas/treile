// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! Game mode with a fake backend: what is recorded before it is done, exact restore, the lease,
//! recovery after a crash, and the detector telling a peer over a real (Unix socket) listener.

use std::collections::BTreeMap;
use std::sync::Mutex as StdMutex;

use treile_core::allowlist::UnitRef;
use treile_core::api::{BackendStatus, GameSignal, LogLine};
use treile_core::backend::{LogsError, UnitsReport};

use super::*;

#[derive(Default)]
struct Fake {
    targets: StdMutex<Vec<PauseAction>>,
    /// `pause x` / `resume x`, in order.
    calls: StdMutex<Vec<String>>,
    /// The state file's content seen at each pause, to prove it was written first.
    state_at_pause: StdMutex<Vec<Vec<PauseAction>>>,
    state_path: StdMutex<Option<PathBuf>>,
    fail_pause: StdMutex<Option<String>>,
    /// A unit whose resume fails until cleared.
    fail_resume: StdMutex<Option<String>>,
    signal: StdMutex<GameSignal>,
}

impl Backend for Fake {
    async fn health(&self) -> BTreeMap<String, BackendStatus> {
        BTreeMap::new()
    }
    async fn units(&self) -> UnitsReport {
        UnitsReport::default()
    }
    async fn logs(&self, _: &UnitRef, _: u32) -> Result<Vec<LogLine>, LogsError> {
        Ok(vec![])
    }
    async fn containers(&self) -> Option<Result<Vec<treile_core::api::Container>, String>> {
        None
    }
    async fn control(
        &self,
        _: &UnitRef,
        _: treile_core::api::UnitAction,
    ) -> Result<treile_core::api::UnitActionResult, treile_core::backend::ControlError> {
        unreachable!()
    }
    async fn game_signal(&self) -> Option<GameSignal> {
        Some(self.signal.lock().unwrap().clone())
    }
    async fn pause_targets(&self) -> Result<Vec<PauseAction>, String> {
        Ok(self.targets.lock().unwrap().clone())
    }
    async fn pause(&self, a: &PauseAction) -> Result<(), String> {
        if let Some(path) = self.state_path.lock().unwrap().as_ref() {
            self.state_at_pause
                .lock()
                .unwrap()
                .push(read_state(path).unwrap());
        }
        self.calls.lock().unwrap().push(format!("pause {}", a.unit));
        match self.fail_pause.lock().unwrap().as_deref() {
            Some(u) if u == a.unit => Err("Access denied".into()),
            _ => Ok(()),
        }
    }
    async fn resume(&self, a: &PauseAction) -> Result<(), String> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("resume {}", a.unit));
        match self.fail_resume.lock().unwrap().as_deref() {
            Some(u) if u == a.unit => Err("Failed to connect to bus".into()),
            _ => Ok(()),
        }
    }
}

fn timer(u: &str) -> PauseAction {
    PauseAction {
        kind: PauseKind::StopTimer,
        unit: u.into(),
    }
}

fn freeze(u: &str) -> PauseAction {
    PauseAction {
        kind: PauseKind::Freeze,
        unit: u.into(),
    }
}

struct Dir(PathBuf);

impl Dir {
    fn new(tag: &str) -> Dir {
        let d = std::env::temp_dir().join(format!("treile-game-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        Dir(d)
    }
    fn state(&self) -> PathBuf {
        self.0.join(STATE_FILE)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn peer_game(state: PathBuf) -> Game {
    Game::new(
        GameModeRole::Peer,
        None,
        vec![],
        PeerClient::new().unwrap(),
        state,
    )
}

fn fake(targets: Vec<PauseAction>, state: &Path) -> Fake {
    let f = Fake::default();
    *f.targets.lock().unwrap() = targets;
    *f.state_path.lock().unwrap() = Some(state.to_owned());
    f
}

fn calls(f: &Fake) -> Vec<String> {
    std::mem::take(&mut *f.calls.lock().unwrap())
}

#[tokio::test]
async fn peer_records_before_pausing_and_restores_exactly_that() {
    let dir = Dir::new("exact");
    let b = fake(
        vec![
            timer("scraper-a.timer"),
            freeze("user:ci-runner-run@x.service"),
        ],
        &dir.state(),
    );
    let g = peer_game(dir.state());
    g.request_at(&b, GameModeSetting::On, 1_000).await;
    assert_eq!(
        calls(&b),
        [
            "pause scraper-a.timer",
            "pause user:ci-runner-run@x.service"
        ]
    );
    // Both steps were in the file before the first was done.
    assert_eq!(b.state_at_pause.lock().unwrap()[0].len(), 2);
    let s = g.status().await;
    assert_eq!(s.state, GameModeSetting::On);
    assert_eq!(s.source, GameModeSource::Peer);
    assert_eq!(s.lease_until_ms, Some(1_000 + 300_000));
    assert_eq!(s.paused.len(), 2);

    // Something else starts meanwhile: off restores only what game mode paused, services
    // before timers.
    b.targets.lock().unwrap().push(timer("scraper-b.timer"));
    g.request_at(&b, GameModeSetting::Off, 2_000).await;
    assert_eq!(
        calls(&b),
        [
            "resume user:ci-runner-run@x.service",
            "resume scraper-a.timer"
        ]
    );
    assert!(!dir.state().exists(), "an empty state is no file");
    let s = g.status().await;
    assert_eq!(s.state, GameModeSetting::Off);
    assert!(s.paused.is_empty());
    assert_eq!(s.since_ms, Some(2_000));
}

#[tokio::test]
async fn renewal_pauses_only_what_is_new() {
    let dir = Dir::new("renew");
    let b = fake(vec![timer("scraper-a.timer")], &dir.state());
    let g = peer_game(dir.state());
    g.request_at(&b, GameModeSetting::On, 0).await;
    // The paused timer is no longer active; a new service run started.
    *b.targets.lock().unwrap() = vec![freeze("scraper-x.service")];
    g.request_at(&b, GameModeSetting::On, 60_000).await;
    assert_eq!(
        calls(&b),
        ["pause scraper-a.timer", "pause scraper-x.service"]
    );
    assert_eq!(read_state(&dir.state()).unwrap().len(), 2);
    assert_eq!(g.status().await.since_ms, Some(0), "still the same game");
}

#[tokio::test]
async fn the_lease_lapses_after_five_minutes_of_silence() {
    let dir = Dir::new("lease");
    let b = fake(vec![timer("scraper-a.timer")], &dir.state());
    let g = peer_game(dir.state());
    g.request_at(&b, GameModeSetting::On, 0).await;
    g.request_at(&b, GameModeSetting::On, 240_000).await; // renewed at 4 min
    g.check_lease_at(&b, 300_000).await;
    assert_eq!(g.status().await.state, GameModeSetting::On, "renewed");
    g.check_lease_at(&b, 539_999).await;
    assert_eq!(g.status().await.state, GameModeSetting::On);
    g.check_lease_at(&b, 540_000).await;
    assert_eq!(g.status().await.state, GameModeSetting::Off);
    assert_eq!(
        calls(&b),
        ["pause scraper-a.timer", "resume scraper-a.timer"]
    );
}

#[tokio::test]
async fn a_restart_restores_what_the_last_run_paused() {
    let dir = Dir::new("recover");
    std::fs::create_dir_all(&dir.0).unwrap();
    write_state(
        &dir.state(),
        &[timer("scraper-a.timer"), freeze("scraper-x.service")],
    )
    .unwrap();
    let b = fake(vec![], &dir.state());
    let g = peer_game(dir.state());
    g.recover(&b).await;
    assert_eq!(
        calls(&b),
        ["resume scraper-x.service", "resume scraper-a.timer"]
    );
    assert!(!dir.state().exists());
    assert_eq!(g.status().await.state, GameModeSetting::Off);
    // Nothing to do the second time.
    g.recover(&b).await;
    assert!(calls(&b).is_empty());
}

#[tokio::test]
async fn no_state_file_no_pause() {
    let dir = Dir::new("nofile");
    std::fs::create_dir_all(&dir.0).unwrap();
    // A directory where the file should be: it cannot be written.
    std::fs::create_dir_all(dir.state().with_extension("json.tmp")).unwrap();
    let b = fake(vec![timer("scraper-a.timer")], &dir.state());
    let g = peer_game(dir.state());
    g.request_at(&b, GameModeSetting::On, 0).await;
    assert!(calls(&b).is_empty(), "nothing paused without a record");
    let s = g.status().await;
    assert!(s.paused.is_empty());
    assert!(
        s.errors[0].starts_with("not paused, state file"),
        "{:?}",
        s.errors
    );
}

#[tokio::test]
async fn a_failed_step_is_reported_and_still_restored() {
    let dir = Dir::new("fail");
    let b = fake(
        vec![timer("scraper-a.timer"), freeze("scraper-x.service")],
        &dir.state(),
    );
    *b.fail_pause.lock().unwrap() = Some("scraper-x.service".into());
    let g = peer_game(dir.state());
    g.request_at(&b, GameModeSetting::On, 0).await;
    let s = g.status().await;
    assert_eq!(s.errors, ["pause scraper-x.service: Access denied"]);
    assert_eq!(s.paused.len(), 2);
    calls(&b);
    g.request_at(&b, GameModeSetting::Auto, 1).await; // auto on a peer releases
    assert_eq!(
        calls(&b),
        ["resume scraper-x.service", "resume scraper-a.timer"]
    );
    assert!(g.status().await.errors.is_empty());
}

fn detector_config() -> GameConfig {
    GameConfig {
        detect_on: "crowpc".into(),
        games: vec!["cs2.exe".into()],
        on_after_seconds: 10,
        off_after_seconds: 60,
    }
}

#[tokio::test]
async fn detector_follows_hysteresis_and_manual_wins() {
    let dir = Dir::new("detector");
    let b = fake(
        vec![PauseAction {
            kind: PauseKind::EndTask,
            unit: "Batch job".into(),
        }],
        &dir.state(),
    );
    let g = Game::new(
        GameModeRole::Detector,
        Some(detector_config()),
        vec![],
        PeerClient::new().unwrap(),
        dir.state(),
    );
    g.observe_at(&b, true, 0).await;
    g.observe_at(&b, true, 8_000).await;
    assert_eq!(g.status().await.state, GameModeSetting::Off);
    g.observe_at(&b, true, 10_000).await;
    let s = g.status().await;
    assert_eq!(
        (s.state, s.source),
        (GameModeSetting::On, GameModeSource::Auto)
    );
    assert_eq!(s.detector.as_deref(), Some("crowpc"));
    assert_eq!(calls(&b), ["pause Batch job"]);

    // Off by hand while the game still runs; detection cannot turn it back on.
    g.request_at(&b, GameModeSetting::Off, 20_000).await;
    g.observe_at(&b, true, 40_000).await;
    let s = g.status().await;
    assert_eq!(
        (s.state, s.source),
        (GameModeSetting::Off, GameModeSource::Manual)
    );
    assert_eq!(calls(&b), ["resume Batch job"]);
    // Back to auto: detection says game.
    g.request_at(&b, GameModeSetting::Auto, 41_000).await;
    assert_eq!(g.status().await.state, GameModeSetting::On);
    // The game quits: off 60 s later.
    g.observe_at(&b, false, 50_000).await;
    g.observe_at(&b, false, 109_999).await;
    assert_eq!(g.status().await.state, GameModeSetting::On);
    g.observe_at(&b, false, 110_000).await;
    assert_eq!(g.status().await.state, GameModeSetting::Off);
}

#[tokio::test]
async fn sample_reads_the_backend_signal() {
    let dir = Dir::new("sample");
    let b = fake(vec![], &dir.state());
    *b.signal.lock().unwrap() = GameSignal {
        busy: false,
        foreground_exe: Some("CS2.exe".into()),
        foreground_fullscreen: true,
    };
    let mut config = detector_config();
    config.on_after_seconds = 0;
    let g = Game::new(
        GameModeRole::Detector,
        Some(config),
        vec![],
        PeerClient::new().unwrap(),
        dir.state(),
    );
    g.sample(&b).await;
    assert_eq!(g.status().await.state, GameModeSetting::On);
}

#[cfg(unix)]
mod over_http {
    //! The detector's announcements reach a peer agent's tailnet router and its lease.

    use std::sync::Arc;

    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    use treile_core::allowlist::Allowlist;
    use treile_core::config::Os;

    use super::*;
    use crate::metrics::Collector;
    use crate::server::{App, LocalGuard, TailnetGuard, local_router, tailnet_router};

    const LOGIN: &str = "owner@example.com";

    fn peer_app(dir: &Dir) -> Arc<App<Fake>> {
        let backend = fake(
            vec![
                timer("user:treile-test-a.timer"),
                freeze("user:treile-test-b.service"),
            ],
            &dir.state(),
        );
        Arc::new(App {
            backend,
            name: "crowpc-dev".into(),
            os: Os::Linux,
            url: "http://crowpc-dev.tail1.ts.net".into(),
            allow: Allowlist::default(),
            metrics: Collector::new(),
            peers: vec![],
            peer_client: PeerClient::new().unwrap(),
            tasks: None,
            game: Some(Arc::new(peer_game(dir.state()))),
            config_sha256: String::new(),
            checks: None,
            always_on: vec![],
        })
    }

    #[tokio::test]
    async fn detector_pauses_and_restores_a_peer() {
        let dir = Dir::new("http");
        let sock = std::env::temp_dir().join(format!("treile-game-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let peer = peer_app(&dir);
        let router = tailnet_router(
            peer.clone(),
            TailnetGuard::from_url(&peer.url, vec![LOGIN.into()]),
        );
        let listener = tokio::net::UnixListener::bind(&sock).unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

        let mut config = detector_config();
        config.on_after_seconds = 0;
        let detector_dir = Dir::new("http-detector");
        let detector = Game::new(
            GameModeRole::Detector,
            Some(config),
            vec![Peer {
                name: "crowpc-dev".into(),
                url: peer.url.clone(),
            }],
            PeerClient::new()
                .unwrap()
                .with_socket("crowpc-dev", &sock, LOGIN),
            detector_dir.state(),
        );
        let windows = fake(vec![], &detector_dir.state());

        detector.observe_at(&windows, true, 0).await;
        let s = peer.game.as_ref().unwrap().status().await;
        assert_eq!(
            (s.state, s.source),
            (GameModeSetting::On, GameModeSource::Peer)
        );
        assert_eq!(s.paused.len(), 2);
        assert!(detector.status().await.errors.is_empty());

        // The peer's /machine and the local GET show it; the local listener cannot change it.
        let res = local_router(peer.clone(), LocalGuard { port: 7307 })
            .oneshot(
                Request::get("/api/v1/game-mode")
                    .header("host", "127.0.0.1:7307")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(body["state"], "on");
        assert_eq!(body["role"], "peer");
        let res = local_router(peer.clone(), LocalGuard { port: 7307 })
            .oneshot(
                Request::post("/api/v1/game-mode")
                    .header("host", "127.0.0.1:7307")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"mode":"off"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);

        // The game ends (off_after 60 s): the peer is told off and restores.
        detector.observe_at(&windows, false, 1_000).await;
        detector.observe_at(&windows, false, 61_000).await;
        let s = peer.game.as_ref().unwrap().status().await;
        assert_eq!(s.state, GameModeSetting::Off);
        assert_eq!(
            calls(&peer.backend),
            [
                "pause user:treile-test-a.timer",
                "pause user:treile-test-b.service",
                "resume user:treile-test-b.service",
                "resume user:treile-test-a.timer"
            ]
        );

        // A peer that is down is reported on the detector, not fatal.
        server.abort();
        let _ = server.await;
        std::fs::remove_file(&sock).unwrap();
        detector
            .request_at(&windows, GameModeSetting::On, 70_000)
            .await;
        let s = detector.status().await;
        assert_eq!(s.state, GameModeSetting::On);
        assert!(
            s.errors[0].starts_with("peer crowpc-dev:"),
            "{:?}",
            s.errors
        );
    }

    #[tokio::test]
    async fn post_needs_a_valid_body_and_the_tailnet() {
        let dir = Dir::new("body");
        let peer = peer_app(&dir);
        let router = || {
            tailnet_router(
                peer.clone(),
                TailnetGuard::from_url(&peer.url, vec![LOGIN.into()]),
            )
        };
        let post = |body: &'static str| {
            Request::post("/api/v1/game-mode")
                .header("host", "crowpc-dev.tail1.ts.net")
                .header("tailscale-user-login", LOGIN)
                .header("content-type", "application/json")
                .body(Body::from(body))
                .unwrap()
        };
        for bad in [r#"{"mode":"maybe"}"#, "", r#"{"mode":"on","x":1}"#] {
            let res = router().oneshot(post(bad)).await.unwrap();
            assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{bad}");
        }
        let res = router().oneshot(post(r#"{"mode":"on"}"#)).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let body: serde_json::Value =
            serde_json::from_slice(&res.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(body["state"], "on");
        assert_eq!(body["paused"].as_array().unwrap().len(), 2);
        // A page from another site cannot.
        let mut req = post(r#"{"mode":"off"}"#);
        req.headers_mut()
            .insert("origin", "https://evil.example".parse().unwrap());
        assert_eq!(
            router().oneshot(req).await.unwrap().status(),
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            peer.game.as_ref().unwrap().status().await.state,
            GameModeSetting::On
        );
    }
}

#[tokio::test]
async fn a_failed_restore_is_kept_and_retried() {
    let dir = Dir::new("retry");
    let b = fake(
        vec![timer("scraper-a.timer"), timer("scraper-b.timer")],
        &dir.state(),
    );
    let g = peer_game(dir.state());
    g.request_at(&b, GameModeSetting::On, 0).await;
    calls(&b);
    *b.fail_resume.lock().unwrap() = Some("scraper-b.timer".into());
    g.request_at(&b, GameModeSetting::Off, 1_000).await;
    calls(&b);
    // The timer that did not come back stays recorded, in memory and on disk.
    assert_eq!(g.status().await.paused, vec![timer("scraper-b.timer")]);
    assert_eq!(
        read_state(&dir.state()).unwrap(),
        vec![timer("scraper-b.timer")]
    );

    // The next check retries only that one; once it works, nothing is left.
    *b.fail_resume.lock().unwrap() = None;
    g.check_lease_at(&b, 31_000).await;
    assert_eq!(calls(&b), ["resume scraper-b.timer"]);
    assert!(g.status().await.paused.is_empty());
    assert!(!dir.state().exists());
    assert_eq!(g.status().await.state, GameModeSetting::Off);
}
