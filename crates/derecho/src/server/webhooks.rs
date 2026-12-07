use crate::server::AppState;
use crate::server::ui::{authorize_dashboard, mask_webhook_url};
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use derecho_core::catalog::RuntimeCatalog;
use derecho_core::config::WebhookConfig;
use derecho_core::hash::hmac_sha256_hex;
use derecho_core::storage::SqliteStore;
use derecho_core::storage::query::{query_agents, query_site_errors_24h_for_site};
use reqwest::Client;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

const WEBHOOK_TIMEOUT: Duration = Duration::from_secs(5);
const ALERT_POLL_INTERVAL: Duration = Duration::from_secs(60);
const AGENT_OFFLINE_SECS: i64 = 3600;
const SPIKE_COOLDOWN: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, Serialize)]
pub struct WebhookEvent {
    pub event: String,
    pub ts: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub site_id: Option<String>,
    pub data: Value,
}

type RecentGoalKey = (String, String, [u8; 16], String, Option<String>, i64);
type GoalDedupeCache = (VecDeque<RecentGoalKey>, HashSet<RecentGoalKey>);

type WebhookWorkerList = Vec<(WebhookConfig, mpsc::Sender<WebhookEvent>)>;
type WebhookState = (WebhookWorkerList, Vec<WebhookConfig>);

#[derive(Clone)]
pub struct WebhookDispatcher {
    state: Arc<RwLock<WebhookState>>,
    reload_mu: Arc<Mutex<()>>,
    seen_goals: Arc<Mutex<GoalDedupeCache>>,
}

impl WebhookDispatcher {
    /// Create a no-op dispatcher (used when no webhooks are configured or in tests).
    pub fn disabled() -> Self {
        Self {
            state: Arc::new(RwLock::new((Vec::new(), Vec::new()))),
            reload_mu: Arc::new(Mutex::new(())),
            seen_goals: Arc::new(Mutex::new((VecDeque::new(), HashSet::new()))),
        }
    }

    fn spawn_workers(webhooks: &[WebhookConfig]) -> WebhookWorkerList {
        if webhooks.is_empty() {
            return Vec::new();
        }
        let mut workers = Vec::with_capacity(webhooks.len());
        for wh in webhooks {
            let (tx, mut rx) = mpsc::channel::<WebhookEvent>(128);
            let wh_cfg = wh.clone();
            tokio::spawn(async move {
                while let Some(ev) = rx.recv().await {
                    let body = serialize_webhook_body(&wh_cfg, &ev);
                    if let Err(e) = deliver_one(&wh_cfg, &ev.event, &body).await {
                        tracing::warn!(
                            url = %mask_webhook_url(&wh_cfg.url),
                            event = %ev.event,
                            error = %e,
                            "webhook delivery failed"
                        );
                    }
                }
            });
            workers.push((wh.clone(), tx));
        }
        workers
    }

    /// Spawn one bounded async worker per configured webhook so a slow/down endpoint never
    /// head-of-line blocks healthy endpoints.
    pub fn start(webhooks: Vec<WebhookConfig>) -> Self {
        let workers = Self::spawn_workers(&webhooks);
        Self {
            state: Arc::new(RwLock::new((workers, webhooks))),
            reload_mu: Arc::new(Mutex::new(())),
            seen_goals: Arc::new(Mutex::new((VecDeque::new(), HashSet::new()))),
        }
    }

    /// Hot-reload webhook workers from the latest `RuntimeCatalog` snapshot, serialized so
    /// concurrent webhook mutations always converge to the committed catalog state.
    pub fn reload_from_catalog(&self, catalog: &RuntimeCatalog) {
        let _guard = self.reload_mu.lock().unwrap_or_else(|e| e.into_inner());
        let webhooks = catalog.webhook_configs();
        let next_workers = Self::spawn_workers(&webhooks);
        if let Ok(mut s) = self.state.write() {
            *s = (next_workers, webhooks);
        }
    }

    pub fn configured_webhooks(&self) -> Vec<WebhookConfig> {
        self.state.read().map(|g| g.1.clone()).unwrap_or_default()
    }

    /// Returns true if this exact goal event has not been emitted recently (bounded 2048-entry
    /// LRU), preventing duplicate `goal_hit` webhooks across at-least-once agent batch retries
    /// even if new rows were appended before retry or the local spool was recreated.
    pub fn record_goal_once(
        &self,
        site_id: &str,
        goal_name: &str,
        visitor_hash: [u8; 16],
        path: &str,
        event_name: Option<&str>,
        ts: i64,
    ) -> bool {
        let key = (
            site_id.to_string(),
            goal_name.to_string(),
            visitor_hash,
            path.to_string(),
            event_name.map(str::to_string),
            ts,
        );
        let Ok(mut guard) = self.seen_goals.lock() else {
            return true;
        };
        if guard.1.contains(&key) {
            return false;
        }
        guard.1.insert(key.clone());
        guard.0.push_back(key);
        while guard.0.len() > 2048 {
            if let Some(old) = guard.0.pop_front() {
                guard.1.remove(&old);
            }
        }
        true
    }

    pub fn is_enabled(&self) -> bool {
        self.state.read().map(|s| !s.0.is_empty()).unwrap_or(false)
    }

    /// Non-blocking emit to all subscribed webhook workers (drops if a worker's queue is full).
    pub fn emit(&self, ev: WebhookEvent) {
        let Ok(state) = self.state.read() else {
            return;
        };
        for (wh, tx) in state.0.iter() {
            if !wh.subscribes(&ev.event, ev.site_id.as_deref()) {
                continue;
            }
            if let Err(e) = tx.try_send(ev.clone()) {
                tracing::debug!(url = %wh.url, error = %e, "webhook queue full; dropping event");
            }
        }
    }

    pub fn emit_goal_hit(
        &self,
        site_id: &str,
        goal_name: &str,
        path: &str,
        event_name: Option<&str>,
        referrer: Option<&str>,
        ts: i64,
    ) {
        if !self.is_enabled() {
            return;
        }
        self.emit(WebhookEvent {
            event: "goal_hit".to_string(),
            ts,
            site_id: Some(site_id.to_string()),
            data: json!({
                "goal": goal_name,
                "path": path,
                "event_name": event_name,
                "referrer": referrer,
            }),
        });
    }
}

fn is_discord_webhook(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url) else {
        return false;
    };
    if parsed.scheme() != "https" || !parsed.path().starts_with("/api/webhooks/") {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    host.eq_ignore_ascii_case("discord.com")
        || host.eq_ignore_ascii_case("discordapp.com")
        || host.to_ascii_lowercase().ends_with(".discord.com")
}

/// Format a `WebhookEvent` as a Discord embed payload when targeting Discord webhooks,
/// or serialize the raw `WebhookEvent` JSON for generic webhook receivers.
pub fn serialize_webhook_body(wh: &WebhookConfig, ev: &WebhookEvent) -> Vec<u8> {
    if !is_discord_webhook(&wh.url) {
        return serde_json::to_vec(ev).unwrap_or_default();
    }
    let site_suffix = ev
        .site_id
        .as_deref()
        .map(|s| format!(" ({s})"))
        .unwrap_or_default();
    let (title, color, desc) = match ev.event.as_str() {
        "goal_hit" => {
            let goal = ev.data.get("goal").and_then(Value::as_str).unwrap_or("Goal");
            let path = ev.data.get("path").and_then(Value::as_str).unwrap_or("/");
            let ref_str = ev
                .data
                .get("referrer")
                .and_then(Value::as_str)
                .map(|r| format!(" · ref `{r}`"))
                .unwrap_or_default();
            (
                format!("Goal: {goal}{site_suffix}"),
                0x16a34a_u32,
                format!("Path `{path}`{ref_str}"),
            )
        }
        "agent_offline" => {
            let aid = ev
                .data
                .get("agent_id")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let mins = ev
                .data
                .get("age_secs")
                .and_then(Value::as_i64)
                .unwrap_or(0)
                / 60;
            (
                format!("Agent Offline: {aid}"),
                0xdc2626_u32,
                format!("No heartbeat received for {mins}m."),
            )
        }
        "agent_recovered" => {
            let aid = ev
                .data
                .get("agent_id")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            (
                format!("Agent Recovered: {aid}"),
                0x16a34a_u32,
                "Agent is back online and reporting.".to_string(),
            )
        }
        "5xx_spike" => {
            let errs = ev
                .data
                .get("errors_5xx_1h")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let tot = ev
                .data
                .get("total_hits_1h")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            (
                format!("5xx Spike{site_suffix}"),
                0xd97706_u32,
                format!("{errs} server errors out of {tot} hits in the last hour."),
            )
        }
        "webhook_test" => (
            "derecho Webhook Connected".to_string(),
            0x2563eb_u32,
            "Test notification from derecho hub (`goal_hit`, `agent_offline`, `agent_recovered`, `5xx_spike`)."
                .to_string(),
        ),
        other => (
            format!("derecho: {other}{site_suffix}"),
            0x2563eb_u32,
            ev.data.to_string(),
        ),
    };
    let payload = json!({
        "username": "derecho",
        "embeds": [{
            "title": title,
            "description": desc,
            "color": color,
        }]
    });
    serde_json::to_vec(&payload).unwrap_or_default()
}

/// Resolve a target HTTP(S) URL via DNS and reject loopback, private, link-local, or internal
/// hosts/IPs, returning the hostname + verified public `SocketAddr`s for DNS-pinned connections.
pub(crate) async fn resolve_pinned_public_addrs(
    raw_url: &str,
) -> Result<(String, Vec<std::net::SocketAddr>), String> {
    let parsed = url::Url::parse(raw_url).map_err(|_| "invalid target URL".to_string())?;
    match parsed.scheme() {
        "http" | "https" => {}
        _ => return Err("only http:// and https:// URLs are allowed".to_string()),
    }
    let Some(host) = parsed.host() else {
        return Err("target URL missing host".to_string());
    };
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "target URL missing port".to_string())?;
    match host {
        url::Host::Ipv4(v4) => {
            if derecho_core::catalog::is_disallowed_ip(std::net::IpAddr::V4(v4)) {
                return Err("target IP is private, loopback, or link-local".to_string());
            }
            Ok((
                v4.to_string(),
                vec![std::net::SocketAddr::new(v4.into(), port)],
            ))
        }
        url::Host::Ipv6(v6) => {
            if derecho_core::catalog::is_disallowed_ip(std::net::IpAddr::V6(v6)) {
                return Err("target IP is private, loopback, or link-local".to_string());
            }
            Ok((
                v6.to_string(),
                vec![std::net::SocketAddr::new(v6.into(), port)],
            ))
        }
        url::Host::Domain(dom) => {
            let dl = dom.trim_end_matches('.').to_ascii_lowercase();
            if dl.is_empty()
                || dl == "localhost"
                || dl.ends_with(".localhost")
                || dl.ends_with(".local")
                || dl.ends_with(".internal")
            {
                return Err("target host cannot be localhost or internal".to_string());
            }
            let addrs: Vec<std::net::SocketAddr> = tokio::net::lookup_host((dom, port))
                .await
                .map_err(|e| format!("DNS resolution failed: {e}"))?
                .collect();
            if addrs.is_empty() {
                return Err("DNS resolution returned no addresses".to_string());
            }
            if addrs
                .iter()
                .any(|a| derecho_core::catalog::is_disallowed_ip(a.ip()))
            {
                return Err(
                    "target hostname resolves to a private, loopback, or link-local IP".to_string(),
                );
            }
            Ok((dom.to_string(), addrs))
        }
    }
}

async fn deliver_one(wh: &WebhookConfig, event_type: &str, body: &[u8]) -> anyhow::Result<u16> {
    let (host, addrs) = resolve_pinned_public_addrs(&wh.url)
        .await
        .map_err(|msg| anyhow::anyhow!("{msg}"))?;
    let client = Client::builder()
        .timeout(WEBHOOK_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(&host, &addrs)
        .user_agent(format!("derecho-webhook/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| anyhow::anyhow!("{}", e.without_url()))?;

    let mut req = client
        .post(&wh.url)
        .header("content-type", "application/json")
        .header("x-derecho-event", event_type)
        .body(body.to_vec());
    if let Some(ref secret) = wh.secret
        && !secret.is_empty()
    {
        let sig = hmac_sha256_hex(secret, body);
        req = req.header("x-derecho-signature", format!("sha256={sig}"));
    }
    let resp = req
        .send()
        .await
        .map_err(|e| anyhow::anyhow!("{}", e.without_url()))?;
    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {status}");
    }
    Ok(status)
}

/// Periodically evaluate agent offline/recovery and 5xx spike conditions for configured webhooks.
pub fn spawn_alert_monitor(
    catalog: RuntimeCatalog,
    store: Arc<SqliteStore>,
    dispatcher: WebhookDispatcher,
) {
    tokio::spawn(async move {
        // Seed offline_seen on startup so historical/already-offline agents don't fire on restart.
        let mut offline_seen: HashSet<String> = {
            let init_store = store.clone();
            let now = Utc::now().timestamp();
            tokio::task::spawn_blocking(move || {
                let Ok(conn) = init_store.read_conn() else {
                    return HashSet::new();
                };
                query_agents(&conn)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|a| {
                        !derecho_core::wire::is_edge_agent(&a.agent_id, &a.version)
                            && (now - a.last_seen_ts).max(0) > AGENT_OFFLINE_SECS
                    })
                    .map(|a| a.agent_id)
                    .collect()
            })
            .await
            .unwrap_or_default()
        };
        let mut spike_cooldown: HashMap<String, Instant> = HashMap::new();

        loop {
            tokio::time::sleep(ALERT_POLL_INTERVAL).await;
            let webhooks = dispatcher.configured_webhooks();
            let wants_alerts = webhooks.iter().any(|w| {
                w.events.iter().any(|e| {
                    matches!(
                        e.as_str(),
                        "*" | "agent_offline" | "agent_recovered" | "5xx_spike"
                    )
                })
            });
            if !wants_alerts {
                continue;
            }
            let now = Utc::now().timestamp();
            let q_store = store.clone();
            let q_sites = catalog.site_ids();
            let snapshot = tokio::task::spawn_blocking(move || {
                let conn = q_store.read_conn()?;
                let agents = query_agents(&conn)?;
                let mut errs = Vec::with_capacity(q_sites.len());
                // Evaluate 5xx spikes over the last 1 hour (matching SPIKE_COOLDOWN) so a
                // recovered burst doesn't re-alert every hour for 24h.
                for sid in &q_sites {
                    let (e5, tot) = query_site_errors_24h_for_site(&conn, sid, now - 3600)?;
                    errs.push((sid.clone(), e5, tot));
                }
                Ok::<_, derecho_core::storage::StorageError>((agents, errs))
            })
            .await;

            let Ok(Ok((agents, site_errs))) = snapshot else {
                continue;
            };

            for a in agents {
                if derecho_core::wire::is_edge_agent(&a.agent_id, &a.version) {
                    continue;
                }
                let age = (now - a.last_seen_ts).max(0);
                if age > AGENT_OFFLINE_SECS {
                    if offline_seen.insert(a.agent_id.clone()) {
                        dispatcher.emit(WebhookEvent {
                            event: "agent_offline".to_string(),
                            ts: now,
                            site_id: None,
                            data: json!({
                                "agent_id": a.agent_id,
                                "last_seen_ts": a.last_seen_ts,
                                "age_secs": age,
                            }),
                        });
                    }
                } else if offline_seen.remove(&a.agent_id) {
                    dispatcher.emit(WebhookEvent {
                        event: "agent_recovered".to_string(),
                        ts: now,
                        site_id: None,
                        data: json!({
                            "agent_id": a.agent_id,
                            "version": a.version,
                        }),
                    });
                }
            }

            for (sid, e5, tot) in site_errs {
                let is_spike = derecho_core::storage::query::is_5xx_spike(e5, tot);
                if is_spike {
                    let cooled = spike_cooldown
                        .get(&sid)
                        .is_none_or(|t| t.elapsed() >= SPIKE_COOLDOWN);
                    if cooled {
                        spike_cooldown.insert(sid.clone(), Instant::now());
                        dispatcher.emit(WebhookEvent {
                            event: "5xx_spike".to_string(),
                            ts: now,
                            site_id: Some(sid),
                            data: json!({
                                "errors_5xx_1h": e5,
                                "total_hits_1h": tot,
                            }),
                        });
                    }
                }
            }
        }
    });
}

#[derive(Serialize)]
pub struct WebhookTestOutcome {
    pub url: String,
    pub ok: bool,
    pub status: Option<u16>,
    pub error: Option<String>,
}

pub async fn run_webhook_test(
    dispatcher: &WebhookDispatcher,
) -> Result<Vec<WebhookTestOutcome>, String> {
    let ev = WebhookEvent {
        event: "webhook_test".to_string(),
        ts: Utc::now().timestamp(),
        site_id: None,
        data: json!({ "message": "derecho webhook test" }),
    };
    let mut outcomes = Vec::new();
    for wh in dispatcher.configured_webhooks() {
        let body = serialize_webhook_body(&wh, &ev);
        let masked = mask_webhook_url(&wh.url);
        match deliver_one(&wh, "webhook_test", &body).await {
            Ok(code) => outcomes.push(WebhookTestOutcome {
                url: masked,
                ok: true,
                status: Some(code),
                error: None,
            }),
            Err(e) => outcomes.push(WebhookTestOutcome {
                url: masked,
                ok: false,
                status: None,
                error: Some(e.to_string()),
            }),
        }
    }
    Ok(outcomes)
}

/// `POST /api/v1/webhooks/test` — sends a test payload synchronously to all configured webhooks.
pub async fn handle_webhook_test(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match run_webhook_test(&state.webhooks).await {
        Ok(outcomes) => Json(outcomes).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_sha256_matches_rfc4231_test_vector_2() {
        // RFC 4231 Test Case 2: key = "Jefe", data = "what do ya want for nothing?"
        let mac = hmac_sha256_hex("Jefe", b"what do ya want for nothing?");
        assert_eq!(
            mac,
            "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
    }

    #[test]
    fn formats_discord_embed_for_discord_webhook_urls() {
        let wh = WebhookConfig {
            url: "https://discord.com/api/webhooks/123/abc".into(),
            events: vec!["goal_hit".into()],
            sites: vec![],
            secret: None,
        };
        let ev = WebhookEvent {
            event: "goal_hit".into(),
            ts: 1_733_300_000,
            site_id: Some("acme".into()),
            data: json!({ "goal": "Contact Form Submitted", "path": "/contact", "referrer": "google.com" }),
        };
        let body: Value = serde_json::from_slice(&serialize_webhook_body(&wh, &ev)).unwrap();
        assert_eq!(body["username"], "derecho");
        assert_eq!(
            body["embeds"][0]["title"],
            "Goal: Contact Form Submitted (acme)"
        );
    }
}
