// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cristóbal Rojas

//! Phone notifications through ntfy (spec §4 `[notify]`, §10). Only the `[notify].machine`
//! agent runs this: every minute it judges the fleet, as `/api/v1/fleet` does, and publishes each
//! danger problem that just appeared, with the plugin's transition and 1-hour cooldown rules
//! (`plugin/worker/health.ts` `alertStep`). A notified problem that clears is published again as
//! resolved under the same `X-Sequence-ID`, which ntfy uses to replace the first message
//! (<https://docs.ntfy.sh/publish/>, "Updating + deleting notifications").
//!
//! The topic is the only secret in Treile: it is read from `topic_file` on each tick, never
//! logged, never put in an error (reqwest errors are stripped of their URL) and never served.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use treile_core::api::{Problem, Severity};
use treile_core::backend::Backend;
use treile_core::config::Notify;

use crate::server::App;

/// How often the fleet is judged.
pub const TICK: Duration = Duration::from_secs(60);
/// After a notification, the same problem stays quiet this long even if it clears and returns.
pub const COOLDOWN_MS: u64 = 60 * 60 * 1000;
pub const STATE_FILE: &str = "notify.json";
const TIMEOUT: Duration = Duration::from_secs(10);

/// Per problem key: when it was last notified, whether it is still a problem, and whether the
/// phone still shows it as one (no resolved message sent yet).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alerts(pub BTreeMap<String, Alert>);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Alert {
    pub notified_at_ms: u64,
    pub active: bool,
    /// A danger message is on the phone and no resolved message has replaced it.
    #[serde(default)]
    pub open: bool,
    /// What was sent, for the resolved message.
    #[serde(default)]
    pub message: String,
}

/// What one tick decides.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Step {
    pub alerts: Alerts,
    pub notify: Vec<Problem>,
    /// `(key, message)` of notified problems that cleared.
    pub resolved: Vec<(String, String)>,
}

/// The machine a problem key is about (`unit:<m>/x`, `partial:<m>:e`, `machine:<m>`, ...).
fn machine_of(key: &str) -> &str {
    let rest = key.split_once(':').map_or(key, |(_, r)| r);
    rest.split(['/', ':']).next().unwrap_or(rest)
}

/// The plugin's `alertStep` for danger problems, plus resolved messages. A problem on a machine
/// that does not answer now is unknown, not cleared: it is kept as it was.
pub fn step(previous: &Alerts, problems: &[Problem], now_ms: u64) -> Step {
    let dangers: BTreeMap<&str, &Problem> = problems
        .iter()
        .filter(|p| p.severity == Severity::Danger)
        .map(|p| (p.key.as_str(), p))
        .collect();
    let unreachable: Vec<&str> = problems
        .iter()
        .filter_map(|p| p.key.strip_prefix("machine:"))
        .collect();
    let mut out = Step::default();
    for (&key, &problem) in &dangers {
        let alert = match previous.0.get(key) {
            Some(before) if before.active => before.clone(),
            Some(before) if now_ms.saturating_sub(before.notified_at_ms) < COOLDOWN_MS => Alert {
                active: true,
                ..before.clone()
            },
            _ => {
                out.notify.push(problem.clone());
                Alert {
                    notified_at_ms: now_ms,
                    active: true,
                    open: true,
                    message: problem.message.clone(),
                }
            }
        };
        out.alerts.0.insert(key.to_owned(), alert);
    }
    for (key, before) in &previous.0 {
        if dangers.contains_key(key.as_str()) {
            continue;
        }
        if before.active && !key.starts_with("machine:") && unreachable.contains(&machine_of(key)) {
            out.alerts.0.insert(key.clone(), before.clone());
            continue;
        }
        if before.open {
            out.resolved.push((key.clone(), before.message.clone()));
        }
        if now_ms.saturating_sub(before.notified_at_ms) < COOLDOWN_MS {
            out.alerts.0.insert(
                key.clone(),
                Alert {
                    active: false,
                    open: false,
                    ..before.clone()
                },
            );
        }
    }
    out
}

/// One ntfy publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub title: &'static str,
    pub body: String,
    /// ntfy priority name.
    pub priority: &'static str,
    pub sequence_id: String,
}

/// `treile-` and 16 hex digits of the key's SHA-256: within ntfy's `[A-Za-z0-9_-]`, 64 chars.
pub fn sequence_id(key: &str) -> String {
    use sha2::{Digest, Sha256};
    let hex: String = Sha256::digest(key.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect();
    format!("treile-{hex}")
}

pub fn problem_message(p: &Problem) -> Message {
    Message {
        title: "Treile: problem in the fleet",
        body: p.message.clone(),
        priority: "high",
        sequence_id: sequence_id(&p.key),
    }
}

pub fn resolved_message(key: &str, message: &str) -> Message {
    Message {
        title: "Treile: resolved",
        body: format!("Resolved: {message}"),
        priority: "low",
        sequence_id: sequence_id(key),
    }
}

/// A value that must never be printed.
#[derive(Clone)]
pub struct Secret(String);

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// The topic in `path`: trimmed, and only ntfy's topic characters, so it cannot change the URL.
/// Errors name the file, never its contents.
fn read_topic(path: &str) -> Result<Secret, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let topic = text.trim();
    if topic.is_empty()
        || topic.len() > 64
        || !topic
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
    {
        return Err(format!(
            "{path}: expected one ntfy topic of up to 64 letters, digits, - and _"
        ));
    }
    Ok(Secret(topic.to_owned()))
}

fn read_token(path: &str) -> Result<Secret, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    let token = text.trim();
    if token.is_empty() || !token.chars().all(|c| c.is_ascii_graphic()) {
        return Err(format!("{path}: expected one access token"));
    }
    Ok(Secret(token.to_owned()))
}

/// Publishes to one ntfy topic.
#[derive(Debug)]
pub struct Publisher {
    client: reqwest::Client,
    base: String,
    topic: Secret,
    token: Option<Secret>,
}

impl Publisher {
    pub fn from_config(config: &Notify, client: reqwest::Client) -> Result<Publisher, String> {
        Ok(Publisher {
            client,
            base: config.ntfy_url.trim_end_matches('/').to_owned(),
            topic: read_topic(&config.topic_file)?,
            token: config.token_file.as_deref().map(read_token).transpose()?,
        })
    }

    /// Errors carry no URL, so no topic.
    pub async fn publish(&self, m: &Message) -> Result<(), String> {
        let mut req = self
            .client
            .post(format!("{}/{}", self.base, self.topic.0))
            .timeout(TIMEOUT)
            .header("X-Title", m.title)
            .header("X-Priority", m.priority)
            .header("X-Sequence-ID", &m.sequence_id)
            .body(m.body.clone());
        if let Some(token) = &self.token {
            req = req.bearer_auth(&token.0);
        }
        let res = req
            .send()
            .await
            .map_err(|e| format!("ntfy: {}", e.without_url()))?;
        if !res.status().is_success() {
            return Err(format!("ntfy answered HTTP {}", res.status().as_u16()));
        }
        Ok(())
    }
}

fn read_alerts(path: &Path) -> Alerts {
    std::fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Written to a temporary file and renamed, as game mode's state file.
fn write_alerts(path: &Path, alerts: &Alerts) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    let body = serde_json::to_vec_pretty(alerts).expect("serializable");
    std::fs::write(&tmp, body).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}

/// Judges the fleet every [`TICK`] and publishes what changed, forever.
pub async fn run<B: Backend>(app: Arc<App<B>>, config: Notify, state_path: PathBuf) {
    let client = match reqwest::Client::builder().build() {
        Ok(c) => c,
        Err(e) => {
            tracing::error!("notify: no HTTP client: {e}");
            return;
        }
    };
    let mut alerts = read_alerts(&state_path);
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut last_error = String::new();
    loop {
        tick.tick().await;
        let publisher = match Publisher::from_config(&config, client.clone()) {
            Ok(p) => p,
            Err(e) => {
                if e != last_error {
                    tracing::warn!("notify: {e}");
                    last_error = e;
                }
                continue;
            }
        };
        last_error.clear();
        let fleet = crate::server::fleet_answer(&app).await;
        let s = step(&alerts, &fleet.problems, crate::game::now_ms());
        if s.alerts != alerts {
            // Stored before publishing, so a restart in between cannot notify twice.
            if let Err(e) = write_alerts(&state_path, &s.alerts) {
                tracing::warn!("notify: state not saved, nothing sent: {e}");
                continue;
            }
            alerts = s.alerts;
        }
        let messages = s
            .notify
            .iter()
            .map(problem_message)
            .chain(s.resolved.iter().map(|(k, m)| resolved_message(k, m)));
        for m in messages {
            match publisher.publish(&m).await {
                Ok(()) => tracing::info!(sequence_id = m.sequence_id, "notify: {}", m.title),
                Err(e) => tracing::warn!(sequence_id = m.sequence_id, "notify: {e}"),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_796_241_600_000;

    fn danger(key: &str) -> Problem {
        Problem {
            key: key.into(),
            severity: Severity::Danger,
            message: format!("{key} broke"),
        }
    }

    fn warning(key: &str) -> Problem {
        Problem {
            severity: Severity::Warning,
            ..danger(key)
        }
    }

    #[test]
    fn notifies_on_transition_resolves_and_keeps_the_cooldown() {
        let fail = [danger("check:a/x")];
        let s = step(&Alerts::default(), &fail, NOW);
        assert_eq!(s.notify, fail);
        let s = step(&s.alerts, &fail, NOW + 60_000);
        assert!(s.notify.is_empty(), "still failing: no repeat");
        let s = step(&s.alerts, &[], NOW + 120_000);
        assert_eq!(
            s.resolved,
            [("check:a/x".to_owned(), "check:a/x broke".to_owned())]
        );
        let s = step(&s.alerts, &fail, NOW + 180_000);
        assert!(s.notify.is_empty(), "failed again within the cooldown");
        let s = step(&s.alerts, &[], NOW + 240_000);
        assert!(s.resolved.is_empty(), "the phone already shows it resolved");
        let s = step(&s.alerts, &fail, NOW + COOLDOWN_MS + 1);
        assert_eq!(s.notify.len(), 1, "failed again after the cooldown");
        assert!(
            step(&Alerts::default(), &[warning("missed:a/t")], NOW)
                .notify
                .is_empty(),
            "warnings never notify"
        );
        let s = step(&s.alerts, &[], NOW + 3 * COOLDOWN_MS);
        assert_eq!(s.resolved.len(), 1);
        assert_eq!(s.alerts, Alerts::default(), "forgotten after the cooldown");
    }

    #[test]
    fn a_problem_on_a_machine_that_went_quiet_is_not_resolved() {
        let s = step(&Alerts::default(), &[danger("unit:laptop/x.service")], NOW);
        let s = step(&s.alerts, &[warning("machine:laptop")], NOW + 60_000);
        assert!(s.resolved.is_empty());
        assert!(s.alerts.0["unit:laptop/x.service"].open);
        // An always_on machine that comes back resolves its own problem.
        let s = step(&Alerts::default(), &[danger("machine:server")], NOW);
        let s = step(&s.alerts, &[], NOW + 60_000);
        assert_eq!(s.resolved[0].0, "machine:server");
    }

    #[test]
    fn messages_share_a_safe_sequence_id() {
        let p = danger("check:a/backup-db");
        let m = problem_message(&p);
        let r = resolved_message(&p.key, &p.message);
        assert_eq!(m.sequence_id, r.sequence_id);
        assert_ne!(m.sequence_id, sequence_id("check:a/other"));
        assert!(m.sequence_id.len() <= 64);
        assert!(
            m.sequence_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
        );
        assert_eq!(
            (m.priority, m.body.as_str()),
            ("high", "check:a/backup-db broke")
        );
        assert_eq!(r.body, "Resolved: check:a/backup-db broke");
    }

    fn files(topic: &str) -> (PathBuf, Notify) {
        let dir = std::env::temp_dir().join(format!("treile-notify-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("topic-{}", topic.len()));
        std::fs::write(&path, format!("{topic}\n")).unwrap();
        let config = Notify {
            machine: "a".into(),
            // Nothing listens here: the request fails at once, without the network.
            ntfy_url: "http://127.0.0.1:9/".into(),
            topic_file: path.display().to_string(),
            token_file: None,
        };
        (path, config)
    }

    #[tokio::test]
    async fn the_topic_never_shows() {
        let topic = "fleet-alerts-s3cr3t";
        let (path, config) = files(topic);
        let p = Publisher::from_config(&config, reqwest::Client::new()).unwrap();
        assert!(!format!("{p:?}").contains(topic));
        let e = p
            .publish(&problem_message(&danger("unit:a/x")))
            .await
            .unwrap_err();
        assert!(e.starts_with("ntfy: "), "{e}");
        assert!(!e.contains(topic), "{e}");
        let alerts = step(&Alerts::default(), &[danger("unit:a/x")], NOW).alerts;
        assert!(!serde_json::to_string(&alerts).unwrap().contains(topic));
        std::fs::remove_file(path).unwrap();
    }

    #[tokio::test]
    async fn publishes_with_title_priority_sequence_id_and_token() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            // Until the body's end: TCP may split the request.
            let mut req = Vec::new();
            let mut buf = [0; 4096];
            while !req.ends_with(b"broke") {
                let n = sock.read(&mut buf).await.unwrap();
                assert!(n > 0, "closed early");
                req.extend_from_slice(&buf[..n]);
            }
            sock.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n")
                .await
                .unwrap();
            String::from_utf8_lossy(&req).to_lowercase()
        });
        let (path, mut config) = files("alerts_1");
        let token = path.with_extension("token");
        std::fs::write(&token, "tk_abc\n").unwrap();
        config.ntfy_url = format!("http://127.0.0.1:{port}");
        config.token_file = Some(token.display().to_string());
        let p = Publisher::from_config(&config, reqwest::Client::new()).unwrap();
        let m = problem_message(&danger("unit:a/x"));
        p.publish(&m).await.unwrap();
        let req = server.await.unwrap();
        assert!(req.starts_with("post /alerts_1 "), "{req}");
        for h in [
            "x-title: treile: problem in the fleet".to_owned(),
            "x-priority: high".to_owned(),
            format!("x-sequence-id: {}", m.sequence_id),
            "authorization: bearer tk_abc".to_owned(),
        ] {
            assert!(req.contains(&h), "{h} in {req}");
        }
        assert!(req.ends_with("unit:a/x broke"), "{req}");
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(token).unwrap();
    }

    #[test]
    fn a_bad_topic_file_is_refused_without_quoting_it() {
        let (path, config) = files("not/a topic?x=1");
        let e = Publisher::from_config(&config, reqwest::Client::new()).unwrap_err();
        assert!(
            e.contains("expected one ntfy topic") && !e.contains("x=1"),
            "{e}"
        );
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn alerts_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("treile-notify-state-{}", std::process::id()));
        let path = dir.join(STATE_FILE);
        let alerts = step(&Alerts::default(), &[danger("unit:a/x")], NOW).alerts;
        write_alerts(&path, &alerts).unwrap();
        assert_eq!(read_alerts(&path), alerts);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
