// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! Router tests with a fake backend: guards, the allowlist on log requests, and that the local
//! listener has no mutation route.

use std::collections::BTreeMap;
use std::sync::Mutex;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;
use treile_core::allowlist::{Allowlist, Manager, UnitRef};
use treile_core::api::{
    BackendStatus, Container, LogLine, UnitAction, UnitActionResult, UnitState,
};
use treile_core::backend::{Backend, ControlError, LogsError, UnitsReport};

use super::*;

#[derive(Default)]
struct Fake {
    /// Units the backend was asked logs for.
    asked: Mutex<Vec<String>>,
    /// Actions the backend was asked to run.
    acted: Mutex<Vec<String>>,
}

impl Backend for Fake {
    async fn health(&self) -> BTreeMap<String, BackendStatus> {
        BTreeMap::from([("systemd".to_owned(), BackendStatus::ok())])
    }
    async fn units(&self) -> UnitsReport {
        UnitsReport {
            units: vec![UnitState {
                name: "scraper-merge.service".into(),
                manager: Manager::System,
                description: "Merge".into(),
                load_state: "loaded".into(),
                active_state: "failed".into(),
                sub_state: "failed".into(),
                result: Some("exit-code".into()),
                exec_main_status: Some(1),
                active_enter_usec: None,
                next_elapse_usec: None,
                last_trigger_usec: None,
                controllable: true,
                failed: true,
            }],
            errors: vec![],
        }
    }
    async fn logs(&self, unit: &UnitRef, lines: u32) -> Result<Vec<LogLine>, LogsError> {
        self.asked.lock().unwrap().push(format!("{unit} {lines}"));
        Ok(vec![LogLine {
            time_usec: 1,
            priority: Some(6),
            identifier: None,
            pid: None,
            message: "hello".into(),
            cursor: "s=1".into(),
        }])
    }
    async fn containers(&self) -> Option<Result<Vec<Container>, String>> {
        Some(Err("docker: cannot connect".into()))
    }
    async fn control(
        &self,
        unit: &UnitRef,
        action: UnitAction,
    ) -> Result<UnitActionResult, ControlError> {
        self.acted
            .lock()
            .unwrap()
            .push(format!("{} {unit}", action.as_str()));
        if unit.name == "scraper-denied.service" {
            return Err(ControlError::Denied("Access denied".into()));
        }
        Ok(UnitActionResult {
            unit: unit.to_string(),
            action,
            job: "/org/freedesktop/systemd1/job/42".into(),
            result: Some("done".into()),
        })
    }
}

const PORT: u16 = 7307;
const HOST: &str = "crowpc-dev.tail1.ts.net";
const LOGIN: &str = "owner@example.com";

fn app() -> Arc<App<Fake>> {
    Arc::new(named_app("crowpc-dev", &format!("https://{HOST}"), vec![]))
}

fn named_app(name: &str, url: &str, peers: Vec<Peer>) -> App<Fake> {
    App {
        backend: Fake::default(),
        name: name.into(),
        os: Os::Linux,
        url: url.into(),
        allow: Allowlist {
            watch: vec!["scraper-*.service".into(), "user:ci-runner.service".into()],
            control: vec!["scraper-*.service".into()],
        },
        metrics: Collector::new(),
        peers,
        peer_client: PeerClient::new().unwrap(),
        tasks: Some(treile_core::config::Tasks {
            watch: vec!["Batch job".into(), "Healthcheck crowpc".into()],
            control: vec!["Batch job".into()],
        }),
        game: None,
        config_sha256: "same".into(),
        checks: None,
        always_on: vec![],
    }
}

fn local(app: Arc<App<Fake>>) -> Router {
    local_router(app, LocalGuard { port: PORT })
}

fn tailnet(app: Arc<App<Fake>>) -> Router {
    tailnet_router(
        app,
        TailnetGuard::from_url(&format!("https://{HOST}"), vec![LOGIN.into()]),
    )
}

async fn send(router: Router, req: Request<Body>) -> (StatusCode, serde_json::Value) {
    let res = router.oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

fn get_local(path: &str) -> Request<Body> {
    Request::get(path)
        .header("host", format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap()
}

fn get_tailnet(path: &str, login: Option<&str>) -> Request<Body> {
    let mut b = Request::get(path).header("host", HOST);
    if let Some(l) = login {
        b = b.header(guard::LOGIN_HEADER, l);
    }
    b.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn local_serves_reads_on_loopback_host() {
    let (status, body) = send(local(app()), get_local("/api/v1/machine")).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["name"], "crowpc-dev");
    assert_eq!(body["units"][0]["failed"], true);
    assert!(body["metrics"]["cpus"].as_u64().unwrap() > 0);
    // A Docker error is reported, not fatal.
    assert!(body.get("containers").is_none());
    assert_eq!(body["errors"][0], "docker: cannot connect");
    let req = Request::get("/api/v1/health")
        .header("host", format!("localhost:{PORT}"))
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(local(app()), req).await.0, StatusCode::OK);
}

#[tokio::test]
async fn machine_reports_checks_and_a_missing_check_dir() {
    let mut a = named_app("crowpc-dev", &format!("https://{HOST}"), vec![]);
    let dir = std::env::temp_dir().join(format!("treile-server-checks-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("backup-db.json"), "not json").unwrap();
    a.checks = Some(treile_core::config::Checks {
        dir: dir.display().to_string(),
        watch: vec!["backup-*".into()],
    });
    let (_, body) = send(local(Arc::new(a)), get_local("/api/v1/machine")).await;
    assert_eq!(body["checks"][0]["name"], "backup-db");
    assert_eq!(body["checks"][0]["status"], "warn");
    std::fs::remove_dir_all(&dir).unwrap();

    let (_, body) = send(
        local(Arc::new({
            let mut a = named_app("crowpc-dev", &format!("https://{HOST}"), vec![]);
            a.checks = Some(treile_core::config::Checks {
                dir: dir.display().to_string(),
                watch: vec!["*".into()],
            });
            a
        })),
        get_local("/api/v1/machine"),
    )
    .await;
    assert!(body.get("checks").is_none());
    assert!(
        body["errors"][1].as_str().unwrap().starts_with("checks: "),
        "{body}"
    );
}

#[tokio::test]
async fn local_refuses_foreign_host_and_origin() {
    for host in ["evil.example", "127.0.0.1:9999", "127.0.0.1"] {
        let req = Request::get("/api/v1/health")
            .header("host", host)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            send(local(app()), req).await.0,
            StatusCode::MISDIRECTED_REQUEST,
            "{host}"
        );
    }
    let req = Request::get("/api/v1/health").body(Body::empty()).unwrap();
    assert_eq!(
        send(local(app()), req).await.0,
        StatusCode::MISDIRECTED_REQUEST,
        "no Host"
    );

    let req = Request::get("/api/v1/health")
        .header("host", format!("127.0.0.1:{PORT}"))
        .header("origin", "https://evil.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(local(app()), req).await.0, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn local_has_no_mutation_route() {
    for path in [
        "/api/v1/units/scraper-merge.service/start",
        "/api/v1/units/scraper-merge.service/restart",
        "/api/v1/units/scraper-merge.service/stop",
        "/api/v1/units/user:ci-runner.service/restart",
    ] {
        let req = Request::post(path)
            .header("host", format!("127.0.0.1:{PORT}"))
            .body(Body::empty())
            .unwrap();
        let status = send(local(app()), req).await.0;
        assert!(
            status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED,
            "{path}: {status}"
        );
    }
}

#[tokio::test]
async fn tailnet_requires_an_allowed_login() {
    let (status, _) = send(tailnet(app()), get_tailnet("/api/v1/machine", None)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, _) = send(
        tailnet(app()),
        get_tailnet("/api/v1/machine", Some("someone@else.com")),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    let (status, body) = send(tailnet(app()), get_tailnet("/api/v1/fleet", Some(LOGIN))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["machines"][0]["reachable"], true);
    assert_eq!(body["machines"].as_array().unwrap().len(), 1, "no peers");
}

#[tokio::test]
async fn tailnet_refuses_foreign_host() {
    let req = Request::get("/api/v1/health")
        .header("host", "evil.example")
        .header(guard::LOGIN_HEADER, LOGIN)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        send(tailnet(app()), req).await.0,
        StatusCode::MISDIRECTED_REQUEST
    );
    let req = Request::get("/api/v1/health")
        .header("host", format!("{HOST}:443"))
        .header(guard::LOGIN_HEADER, LOGIN)
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(tailnet(app()), req).await.0, StatusCode::OK);
}

#[tokio::test]
async fn logs_only_for_watched_units() {
    let app = app();
    let (status, body) = send(
        local(app.clone()),
        get_local("/api/v1/units/scraper-merge.service/logs?lines=5"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["lines"][0]["message"], "hello");
    let (status, _) = send(
        local(app.clone()),
        get_local("/api/v1/units/user:ci-runner.service/logs"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        local(app.clone()),
        get_local("/api/v1/units/user:ci-runner.service/logs?lines=999999"),
    )
    .await;
    assert_eq!(status, StatusCode::OK);

    for refused in [
        "/api/v1/units/sshd.service/logs",
        "/api/v1/units/ci-runner.service/logs", // the user: unit, asked as a system unit
        "/api/v1/units/scraper-*.service/logs", // a glob, not a unit
        "/api/v1/units/--since=yesterday/logs",
        "/api/v1/units/scraper-a.service%20-n/logs",
    ] {
        let (status, _) = send(local(app.clone()), get_local(refused)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{refused}");
    }
    assert_eq!(
        *app.backend.asked.lock().unwrap(),
        [
            "scraper-merge.service 5",
            "user:ci-runner.service 200",
            "user:ci-runner.service 2000"
        ]
    );
}

fn post_tailnet(path: &str) -> axum::http::request::Builder {
    Request::post(path)
        .header("host", HOST)
        .header(guard::LOGIN_HEADER, LOGIN)
}

#[tokio::test]
async fn control_needs_control_and_watch() {
    let app = app();
    for action in ["start", "stop", "restart"] {
        let path = format!("/api/v1/units/scraper-merge.service/{action}");
        let (status, body) = send(
            tailnet(app.clone()),
            post_tailnet(&path).body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{action}");
        assert_eq!(body["action"], action);
        assert_eq!(body["unit"], "scraper-merge.service");
        assert_eq!(body["result"], "done");
    }
    for (path, want) in [
        // Watched, not in control.
        (
            "/api/v1/units/user:ci-runner.service/restart",
            StatusCode::FORBIDDEN,
        ),
        // Not watched: invisible, as for logs.
        ("/api/v1/units/sshd.service/restart", StatusCode::NOT_FOUND),
        (
            "/api/v1/units/ci-runner.service/restart",
            StatusCode::NOT_FOUND,
        ),
        (
            "/api/v1/units/scraper-*.service/restart",
            StatusCode::NOT_FOUND,
        ),
        ("/api/v1/units/--all/restart", StatusCode::NOT_FOUND),
        // Not an action.
        (
            "/api/v1/units/scraper-merge.service/reload",
            StatusCode::NOT_FOUND,
        ),
        (
            "/api/v1/units/scraper-merge.service/kill",
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (status, _) = send(
            tailnet(app.clone()),
            post_tailnet(path).body(Body::empty()).unwrap(),
        )
        .await;
        assert_eq!(status, want, "{path}");
    }
    assert_eq!(
        *app.backend.acted.lock().unwrap(),
        [
            "start scraper-merge.service",
            "stop scraper-merge.service",
            "restart scraper-merge.service"
        ]
    );
}

#[tokio::test]
async fn control_needs_login_and_same_origin() {
    let app = app();
    let path = "/api/v1/units/scraper-merge.service/restart";
    let no_login = Request::post(path)
        .header("host", HOST)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        send(tailnet(app.clone()), no_login).await.0,
        StatusCode::FORBIDDEN
    );
    for (name, value) in [
        ("origin", "https://evil.example"),
        ("origin", "http://crowpc-dev.tail1.ts.net"),
        ("origin", "null"),
        ("sec-fetch-site", "cross-site"),
        ("sec-fetch-site", "same-site"),
    ] {
        let req = post_tailnet(path)
            .header(name, value)
            .body(Body::empty())
            .unwrap();
        assert_eq!(
            send(tailnet(app.clone()), req).await.0,
            StatusCode::FORBIDDEN,
            "{name}: {value}"
        );
    }
    assert!(app.backend.acted.lock().unwrap().is_empty());
    // This machine's own page may.
    let req = post_tailnet(path)
        .header("origin", format!("https://{HOST}"))
        .header("sec-fetch-site", "same-origin")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(tailnet(app.clone()), req).await.0, StatusCode::OK);
    // Reads stay open to any origin the guard lets through.
    let req = Request::get("/api/v1/health")
        .header("host", HOST)
        .header(guard::LOGIN_HEADER, LOGIN)
        .header("sec-fetch-site", "cross-site")
        .body(Body::empty())
        .unwrap();
    assert_eq!(send(tailnet(app.clone()), req).await.0, StatusCode::OK);
    // GET on a control route is not an action.
    let req = Request::get(path)
        .header("host", HOST)
        .header(guard::LOGIN_HEADER, LOGIN)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        send(tailnet(app), req).await.0,
        StatusCode::METHOD_NOT_ALLOWED
    );
}

#[tokio::test]
async fn control_refused_by_systemd_is_403() {
    let mut a = named_app("crowpc-dev", &format!("https://{HOST}"), vec![]);
    a.allow.watch.push("scraper-denied.service".into());
    let req = post_tailnet("/api/v1/units/scraper-denied.service/stop")
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(tailnet(Arc::new(a)), req).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(body["error"], "systemd refused: Access denied");
}

#[cfg(unix)]
mod fleet {
    //! Fan-out (plan task 4): agents on temp Unix sockets, reached with a test identity header
    //! in place of `tailscale serve`.

    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use super::*;

    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Dir {
            let d = std::env::temp_dir().join(format!("treile-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            Dir(d)
        }
        fn sock(&self, name: &str) -> PathBuf {
            self.0.join(format!("{name}.sock"))
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn url(name: &str) -> String {
        format!("http://{name}.tail1.ts.net")
    }

    /// Serves a peer agent's tailnet router on `path`, as `tailscale serve` would reach it.
    fn serve_peer(name: &str, path: &Path) -> tokio::task::JoinHandle<()> {
        serve_peer_with(named_app(name, &url(name), vec![]), path)
    }

    fn serve_peer_with(app: App<Fake>, path: &Path) -> tokio::task::JoinHandle<()> {
        let name = app.name.clone();
        let app = Arc::new(app);
        let router = tailnet_router(app, TailnetGuard::from_url(&url(&name), vec![LOGIN.into()]));
        let listener = tokio::net::UnixListener::bind(path).unwrap();
        tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        })
    }

    fn peer(name: &str) -> Peer {
        Peer {
            name: name.into(),
            url: url(name),
        }
    }

    #[tokio::test]
    async fn fleet_flags_a_peer_whose_config_differs() {
        let dir = Dir::new("drift");
        let _same = serve_peer("same", &dir.sock("same"));
        let mut other = named_app("other", &url("other"), vec![]);
        other.config_sha256 = "different".into();
        let _other = serve_peer_with(other, &dir.sock("other"));
        let mut a = named_app("a", &url("a"), ["same", "other"].map(peer).to_vec());
        a.peer_client = PeerClient::new()
            .unwrap()
            .with_socket("same", &dir.sock("same"), LOGIN)
            .with_socket("other", &dir.sock("other"), LOGIN);
        let (_, body) = send(local(Arc::new(a)), get_local("/api/v1/fleet")).await;
        let m = body["machines"].as_array().unwrap();
        assert_eq!(m[0]["machine"]["config_sha256"], "same");
        let drift = |i: usize| {
            m[i]["machine"]["errors"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e.as_str().unwrap().contains("fleet.toml differs"))
        };
        assert!(!drift(1), "{}", m[1]);
        assert!(drift(2), "{}", m[2]);
    }

    #[tokio::test]
    async fn fleet_fans_out_and_marks_dead_peers() {
        let dir = Dir::new("fanout");
        let _b = serve_peer("b", &dir.sock("b"));
        // A peer that accepts connections and never answers.
        let hung = tokio::net::UnixListener::bind(dir.sock("hung")).unwrap();
        // A peer whose allow list does not have this machine's owner.
        let _strict = serve_peer("strict", &dir.sock("strict"));

        let mut a = named_app(
            "a",
            &url("a"),
            ["b", "dead", "hung", "strict"].map(peer).to_vec(),
        );
        a.peer_client = PeerClient::new()
            .unwrap()
            .with_timeout(Duration::from_millis(500))
            .with_socket("b", &dir.sock("b"), LOGIN)
            .with_socket("dead", &dir.sock("dead"), LOGIN)
            .with_socket("hung", &dir.sock("hung"), LOGIN)
            .with_socket("strict", &dir.sock("strict"), "intruder@example.com");
        a.always_on = vec!["dead".into()];
        let a = Arc::new(a);

        let started = Instant::now();
        let (status, body) = send(local(a.clone()), get_local("/api/v1/fleet")).await;
        // Peers are asked in parallel: the hung one's timeout bounds the whole answer.
        assert!(
            started.elapsed() < Duration::from_millis(1500),
            "{:?}",
            started.elapsed()
        );
        drop(hung);
        assert_eq!(status, StatusCode::OK);
        let m = body["machines"].as_array().unwrap();
        let names: Vec<_> = m.iter().map(|e| e["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["a", "b", "dead", "hung", "strict"]);

        assert_eq!(m[0]["reachable"], true);
        assert_eq!(m[1]["reachable"], true, "{}", m[1]);
        assert_eq!(m[1]["machine"]["name"], "b");
        assert_eq!(m[1]["machine"]["units"][0]["name"], "scraper-merge.service");
        assert!(m[1]["latency_ms"].is_u64());

        for (i, why) in [(2, "connect"), (3, "no answer within 500 ms"), (4, "403")] {
            assert_eq!(m[i]["reachable"], false, "{}", m[i]);
            assert!(m[i].get("machine").is_none());
            let error = m[i]["error"].as_str().unwrap();
            assert!(error.contains(why), "{}: {error}", m[i]["name"]);
        }
        assert!(
            m[4]["error"]
                .as_str()
                .unwrap()
                .contains("not an allowed Tailscale login"),
            "the peer's reason is passed on"
        );
        // Problems are judged here: only the always_on machine pages when it is gone.
        let severity = |key: &str| {
            body["problems"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["key"] == key)
                .map(|p| p["severity"].as_str().unwrap().to_owned())
        };
        assert_eq!(severity("machine:dead").as_deref(), Some("danger"));
        assert_eq!(severity("machine:hung").as_deref(), Some("warning"));
        assert_eq!(
            severity("unit:a/scraper-merge.service").as_deref(),
            Some("danger")
        );
    }

    #[tokio::test]
    async fn a_stopped_peer_is_unreachable_on_the_next_poll() {
        let dir = Dir::new("stopped");
        let b = serve_peer("b", &dir.sock("b"));
        let mut a = named_app("a", &url("a"), vec![peer("b")]);
        a.peer_client = PeerClient::new()
            .unwrap()
            .with_socket("b", &dir.sock("b"), LOGIN);
        let a = Arc::new(a);

        let (_, body) = send(tailnet_a(a.clone()), get_a("/api/v1/fleet")).await;
        assert_eq!(body["machines"][1]["reachable"], true);

        b.abort();
        let _ = b.await;
        std::fs::remove_file(dir.sock("b")).unwrap();

        let (status, body) = send(tailnet_a(a.clone()), get_a("/api/v1/fleet")).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["machines"][0]["reachable"], true);
        assert_eq!(body["machines"][1]["reachable"], false);
        assert!(body["machines"][1]["error"].is_string());
    }

    #[tokio::test]
    async fn a_peer_answering_as_another_machine_is_flagged() {
        let dir = Dir::new("misnamed");
        // crowpc's URL, but the agent there picked the section "b".
        let _b = serve_peer("b", &dir.sock("b"));
        let client = PeerClient::new()
            .unwrap()
            .with_socket("crowpc", &dir.sock("b"), LOGIN);
        let entry = client
            .fetch(&Peer {
                name: "crowpc".into(),
                url: url("b"),
            })
            .await;
        assert!(!entry.reachable);
        assert!(entry.error.unwrap().contains("answered as machine \"b\""));
    }

    fn tailnet_a(app: Arc<App<Fake>>) -> Router {
        tailnet_router(app, TailnetGuard::from_url(&url("a"), vec![LOGIN.into()]))
    }

    fn get_a(path: &str) -> Request<Body> {
        Request::get(path)
            .header("host", "a.tail1.ts.net")
            .header(guard::LOGIN_HEADER, LOGIN)
            .body(Body::empty())
            .unwrap()
    }
}

// --- POST /mcp on the local listener (plan task 9) ---

fn mcp_initialize(origin: Option<&str>) -> Request<Body> {
    let mut b = Request::post("/mcp")
        .header("host", format!("127.0.0.1:{PORT}"))
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream");
    if let Some(o) = origin {
        b = b.header("origin", o);
    }
    let body = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "initialize",
        "params": {
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": { "name": "test", "version": "0" }
        }
    });
    b.body(Body::from(body.to_string())).unwrap()
}

#[tokio::test]
async fn mcp_answers_initialize_on_the_local_listener() {
    let res = local(app()).oneshot(mcp_initialize(None)).await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    assert!(text.contains("\"name\":\"treile\""), "{text}");
    assert!(text.contains("\"tools\""), "{text}");
}

#[tokio::test]
async fn mcp_refuses_a_foreign_origin_and_host() {
    let res = local(app())
        .oneshot(mcp_initialize(Some("https://evil.example")))
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    let mut req = mcp_initialize(None);
    req.headers_mut()
        .insert("host", "evil.example".parse().unwrap());
    assert_eq!(
        local(app()).oneshot(req).await.unwrap().status(),
        StatusCode::MISDIRECTED_REQUEST
    );
}

#[tokio::test]
async fn mcp_is_not_on_the_tailnet_listener() {
    let mut req = mcp_initialize(None);
    req.headers_mut().insert("host", HOST.parse().unwrap());
    req.headers_mut()
        .insert("tailscale-user-login", LOGIN.parse().unwrap());
    assert_eq!(
        tailnet(app()).oneshot(req).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
}

#[tokio::test]
async fn phone_page_is_served_on_both_listeners() {
    for (name, router, req) in [
        ("local", local(app()), get_local("/")),
        ("tailnet", tailnet(app()), get_tailnet("/", Some(LOGIN))),
    ] {
        let res = router.oneshot(req).await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{name}");
        let h = res.headers();
        assert_eq!(h["content-type"], "text/html; charset=utf-8");
        let csp = h["content-security-policy"].to_str().unwrap();
        assert!(csp.starts_with("default-src 'none'"), "{csp}");
        assert!(csp.contains("connect-src 'self'") && csp.contains("frame-ancestors 'none'"));
        assert!(!csp.contains("unsafe"), "{csp}");
        assert_eq!(h["x-content-type-options"], "nosniff");
        let body = res.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], page::INDEX.as_bytes(), "{name}");
    }
    // Same guards as the API: no login on the tailnet, a foreign Host locally.
    assert_eq!(
        send(tailnet(app()), get_tailnet("/", None)).await.0,
        StatusCode::FORBIDDEN
    );
    let req = Request::get("/")
        .header("host", "evil.example")
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        send(local(app()), req).await.0,
        StatusCode::MISDIRECTED_REQUEST
    );
}

#[tokio::test]
async fn page_icons_are_served_on_both_listeners() {
    for (path, content_type, body) in [
        ("/favicon.svg", "image/svg+xml", page::FAVICON.as_bytes()),
        ("/apple-touch-icon.png", "image/png", page::TOUCH_ICON),
    ] {
        for (name, router, req) in [
            ("local", local(app()), get_local(path)),
            ("tailnet", tailnet(app()), get_tailnet(path, Some(LOGIN))),
        ] {
            let res = router.oneshot(req).await.unwrap();
            assert_eq!(res.status(), StatusCode::OK, "{name} {path}");
            let h = res.headers();
            assert_eq!(h["content-type"], content_type);
            assert_eq!(h["content-security-policy"], "default-src 'none'");
            assert_eq!(h["x-content-type-options"], "nosniff");
            let got = res.into_body().collect().await.unwrap().to_bytes();
            assert_eq!(&got[..], body, "{name} {path}");
        }
        assert!(page::INDEX.contains(&format!("href=\"{path}\"")), "{path}");
    }
    assert!(!page::FAVICON.contains("<script"), "an inert icon");
}

// --- tasks and windows routes (plan task 7) ---

fn post_tailnet_empty(path: &str) -> Request<Body> {
    Request::post(path)
        .header("host", HOST)
        .header("tailscale-user-login", LOGIN)
        .body(Body::empty())
        .unwrap()
}

#[tokio::test]
async fn task_actions_need_watch_and_control_and_the_tailnet() {
    // The fake backend has no tasks: an allowed task reaches it and gets its 503.
    let (status, _) = send(
        tailnet(app()),
        post_tailnet_empty("/api/v1/tasks/Batch%20job/run"),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _) = send(
        tailnet(app()),
        post_tailnet_empty("/api/v1/tasks/Healthcheck%20crowpc/end"),
    )
    .await;
    assert_eq!(status, StatusCode::FORBIDDEN, "watched, not in control");
    let (status, _) = send(
        tailnet(app()),
        post_tailnet_empty("/api/v1/tasks/Other/run"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "not watched");
    let (status, _) = send(
        tailnet(app()),
        post_tailnet_empty("/api/v1/tasks/Batch%20job/delete"),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "no such action");
    let req = Request::post("/api/v1/tasks/Batch%20job/run")
        .header("host", format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    let status = send(local(app()), req).await.0;
    assert!(
        status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED,
        "local: {status}"
    );
}

#[tokio::test]
async fn windows_routes_without_rules() {
    let (status, body) = send(local(app()), get_local("/api/v1/windows")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(body["error"], "this machine has no window rules");
    let (status, _) = send(tailnet(app()), post_tailnet_empty("/api/v1/windows/apply")).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let req = Request::post("/api/v1/windows/apply")
        .header("host", format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    let status = send(local(app()), req).await.0;
    assert!(
        status == StatusCode::NOT_FOUND || status == StatusCode::METHOD_NOT_ALLOWED,
        "local: {status}"
    );
}

// --- what tailscale serve sends to a unix: backend (seen live on crowpc-dev) ---

fn serve_unix_request(forwarded: Option<&str>) -> Request<Body> {
    // Serve 1.104 rewrites Host to `localhost` for a unix socket backend and puts the name the
    // caller used in X-Forwarded-Host.
    let mut b = Request::get("/api/v1/health")
        .header("host", "localhost")
        .header("tailscale-user-login", LOGIN);
    if let Some(f) = forwarded {
        b = b.header("x-forwarded-host", f);
    }
    b.body(Body::empty()).unwrap()
}

#[tokio::test]
async fn tailnet_accepts_serve_unix_requests_by_x_forwarded_host() {
    let (status, _) = send(tailnet(app()), serve_unix_request(Some(HOST))).await;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = send(
        tailnet(app()),
        serve_unix_request(Some(&format!("{HOST}:443"))),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn tailnet_refuses_localhost_without_or_with_a_foreign_forwarded_host() {
    let (status, body) = send(tailnet(app()), serve_unix_request(None)).await;
    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    let msg = body["error"].as_str().unwrap();
    assert!(
        msg.contains("got Host Some(\"localhost\")") && msg.contains(HOST),
        "{msg}"
    );
    let (status, _) = send(tailnet(app()), serve_unix_request(Some("evil.example"))).await;
    assert_eq!(status, StatusCode::MISDIRECTED_REQUEST);
    // A foreign Host is refused even with the right X-Forwarded-Host.
    let req = Request::get("/api/v1/health")
        .header("host", "evil.example")
        .header("x-forwarded-host", HOST)
        .header("tailscale-user-login", LOGIN)
        .body(Body::empty())
        .unwrap();
    assert_eq!(
        send(tailnet(app()), req).await.0,
        StatusCode::MISDIRECTED_REQUEST
    );
}

#[tokio::test]
async fn local_listener_ignores_x_forwarded_host() {
    let req = Request::get("/api/v1/health")
        .header("host", "localhost")
        .header("x-forwarded-host", format!("127.0.0.1:{PORT}"))
        .body(Body::empty())
        .unwrap();
    let (status, body) = send(local(app()), req).await;
    assert_eq!(
        status,
        StatusCode::MISDIRECTED_REQUEST,
        "port-less localhost is not the loopback listener"
    );
    assert!(
        body["error"]
            .as_str()
            .unwrap()
            .contains("expected \"127.0.0.1:7307\""),
        "{body}"
    );
}
