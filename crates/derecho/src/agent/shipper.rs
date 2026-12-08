use crate::agent::spool::LocalSpool;
use chrono::Utc;
use derecho_core::config::{AgentConfig, SiteConfig};
use derecho_core::hash::{DailySaltStore, utc_day};
use derecho_core::wire::{AgentSitesPayload, BatchAck, BatchPayload, SaltResponse};
use reqwest::Client;
use reqwest::header::{AUTHORIZATION, CONTENT_ENCODING, CONTENT_TYPE};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

const SALT_REFRESH_TTL: Duration = Duration::from_secs(300);
const BOT_IP_REFRESH_TTL: Duration = Duration::from_secs(86_400);
const CATALOG_REFRESH_TTL: Duration = Duration::from_secs(3_600);
const SITES_REFRESH_TTL: Duration = Duration::from_secs(60);
const HEARTBEAT_INTERVAL: Duration = Duration::from_secs(60);

pub struct HubShipper {
    client: Client,
    hub_url: String,
    token: String,
    agent_id: String,
    batch_size: usize,
    last_synced: Mutex<HashMap<(String, i32), Instant>>,
    next_bot_ip_sync: Mutex<Option<Instant>>,
    next_catalog_sync: Mutex<Option<Instant>>,
    next_sites_sync: Mutex<Option<Instant>>,
    last_contact: Mutex<Option<Instant>>,
    /// Frozen upper spool row id for an unacknowledged batch so retries resend the exact
    /// same `batch_id` and row slice even if new events arrive during retry backoff.
    in_flight_max_id: Mutex<Option<i64>>,
}

impl HubShipper {
    pub fn new(cfg: &AgentConfig) -> anyhow::Result<Self> {
        let client = Client::builder()
            .timeout(Duration::from_secs(15))
            .user_agent(format!("derecho-agent/{}", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            client,
            hub_url: cfg.hub_url.trim_end_matches('/').to_string(),
            token: cfg.token.clone(),
            agent_id: cfg.agent_id.clone(),
            batch_size: cfg.batch_size.max(1),
            last_synced: Mutex::new(HashMap::new()),
            next_bot_ip_sync: Mutex::new(None),
            next_catalog_sync: Mutex::new(None),
            next_sites_sync: Mutex::new(None),
            last_contact: Mutex::new(None),
            in_flight_max_id: Mutex::new(None),
        })
    }

    /// Fetch today's ephemeral salt for `site_id` from the hub and store it locally.
    /// Re-fetches periodically (`SALT_REFRESH_TTL`) and whenever a previous sync failed,
    /// so a temporary hub outage or hub restart never poisons deduplication for the day.
    pub async fn sync_salt(&self, site_id: &str, salts: &DailySaltStore) -> anyhow::Result<()> {
        let day = utc_day(Utc::now().timestamp());
        {
            let guard = self.last_synced.lock().expect("salt sync lock poisoned");
            if let Some(ts) = guard.get(&(site_id.to_string(), day))
                && ts.elapsed() < SALT_REFRESH_TTL
            {
                return Ok(());
            }
        }

        let url = format!("{}/ingest/v1/salt?site_id={}", self.hub_url, site_id);
        let mut req = self.client.get(&url);
        if !self.token.is_empty() {
            req = req.header(AUTHORIZATION, format!("Bearer {}", self.token));
        }
        let resp = req.send().await?.error_for_status()?;
        let body: SaltResponse = resp.json().await?;
        let raw = hex::decode(&body.salt_hex)?;
        let salt: [u8; 32] = raw
            .try_into()
            .map_err(|_| anyhow::anyhow!("hub returned invalid salt length"))?;
        salts.insert(&body.site_id, body.day, salt);
        if let (Some(nd), Some(nhex)) = (body.next_day, body.next_salt_hex.as_deref())
            && let Ok(nraw) = hex::decode(nhex)
            && let Ok(nsalt) = <[u8; 32]>::try_from(nraw)
        {
            salts.insert(&body.site_id, nd, nsalt);
        }

        let mut guard = self.last_synced.lock().expect("salt sync lock poisoned");
        guard.retain(|(_, d), _| *d >= day);
        guard.insert((body.site_id, body.day), Instant::now());
        Ok(())
    }

    /// Fetch official AI crawler IP ranges from the hub once per day and update the local
    /// `DYNAMIC_BOT_IPS` table (no-op if hub hasn't synced any dynamic feeds yet).
    pub async fn sync_bot_ips(&self) -> anyhow::Result<()> {
        {
            let guard = self
                .next_bot_ip_sync
                .lock()
                .expect("bot_ip sync lock poisoned");
            if let Some(deadline) = *guard
                && Instant::now() < deadline
            {
                return Ok(());
            }
        }
        let url = format!("{}/ingest/v1/bot-ips", self.hub_url);
        let mut req = self.client.get(&url);
        if !self.token.is_empty() {
            req = req.header(AUTHORIZATION, format!("Bearer {}", self.token));
        }
        let resp = req.send().await?.error_for_status()?;
        let body: derecho_core::botip::BotIpFeedPayload = resp.json().await?;
        let next_deadline = if !body.ranges.is_empty() {
            let ts = body.updated_ts.unwrap_or_else(|| Utc::now().timestamp());
            derecho_core::botip::update_dynamic_bot_ips(body.ranges, ts);
            Instant::now() + BOT_IP_REFRESH_TTL
        } else {
            // Back off for 5 minutes when hub has no dynamic ranges yet (e.g. air-gapped or boot)
            // instead of polling on every 2s flush tick.
            Instant::now() + Duration::from_secs(300)
        };
        *self
            .next_bot_ip_sync
            .lock()
            .expect("bot_ip sync lock poisoned") = Some(next_deadline);
        Ok(())
    }

    /// Fetch the hub's active agent catalog (`GET /ingest/v1/catalog`) and hot-swap it locally
    /// so newly published or configured agents reach collectors with no restart or binary upgrade.
    pub async fn sync_catalog(&self) -> anyhow::Result<Option<String>> {
        {
            let guard = self
                .next_catalog_sync
                .lock()
                .expect("catalog sync lock poisoned");
            if let Some(deadline) = *guard
                && Instant::now() < deadline
            {
                return Ok(None);
            }
        }
        let url = format!("{}/ingest/v1/catalog", self.hub_url);
        let mut req = self.client.get(&url);
        if !self.token.is_empty() {
            req = req.header(AUTHORIZATION, format!("Bearer {}", self.token));
        }
        let resp = req.send().await?.error_for_status()?;
        let body: derecho_core::agents::AgentCatalog = resp.json().await?;
        let version = derecho_core::agents::replace_feed_catalog(body)
            .map_err(|e| anyhow::anyhow!("hub returned invalid agent catalog: {e}"))?;
        *self
            .next_catalog_sync
            .lock()
            .expect("catalog sync lock poisoned") = Some(Instant::now() + CATALOG_REFRESH_TTL);
        Ok(Some(version))
    }

    /// Fetch the hub's merged site catalog (TOML + SQLite DB sites) once per minute so
    /// Day-2 sites added via MCP or `/settings` work on remote agents with zero SSH or restarts.
    /// Returns `Ok(Some(sites))` when refreshed, `Ok(None)` when within TTL.
    pub async fn sync_sites(&self) -> anyhow::Result<Option<Vec<SiteConfig>>> {
        {
            let guard = self
                .next_sites_sync
                .lock()
                .expect("sites sync lock poisoned");
            if let Some(deadline) = *guard
                && Instant::now() < deadline
            {
                return Ok(None);
            }
        }
        let url = format!("{}/ingest/v1/sites", self.hub_url);
        let mut req = self.client.get(&url);
        if !self.token.is_empty() {
            req = req.header(AUTHORIZATION, format!("Bearer {}", self.token));
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => {
                // Back off for 60s on network error so a blackholed hub never stalls log tailing.
                *self
                    .next_sites_sync
                    .lock()
                    .expect("sites sync lock poisoned") = Some(Instant::now() + SITES_REFRESH_TTL);
                return Err(e.into());
            }
        };
        if !resp.status().is_success() {
            // Back off 5 minutes on 404 (older hub without /ingest/v1/sites) or 60s on other errors.
            let backoff = if resp.status() == reqwest::StatusCode::NOT_FOUND {
                Duration::from_secs(300)
            } else {
                SITES_REFRESH_TTL
            };
            *self
                .next_sites_sync
                .lock()
                .expect("sites sync lock poisoned") = Some(Instant::now() + backoff);
            return Err(resp.error_for_status().unwrap_err().into());
        }
        let body: AgentSitesPayload = resp.json().await?;
        *self
            .next_sites_sync
            .lock()
            .expect("sites sync lock poisoned") = Some(Instant::now() + SITES_REFRESH_TTL);
        let sites = body
            .sites
            .into_iter()
            .map(|s| SiteConfig {
                id: s.id,
                domains: s.domains,
                ignore_paths: s.ignore_paths,
                goals: vec![],
                funnels: vec![],
            })
            .collect();
        Ok(Some(sites))
    }

    /// Drain one batch from `spool`, zstd-compress it, and ship to `derecho server`.
    /// When `spool` is empty, sends a lightweight keepalive heartbeat every `HEARTBEAT_INTERVAL`
    /// (and once on startup) so Fleet Health can distinguish quiet agents from offline ones.
    /// Returns the number of accepted events.
    pub async fn ship_once(&self, spool: &LocalSpool) -> anyhow::Result<usize> {
        let pinned = *self
            .in_flight_max_id
            .lock()
            .expect("in_flight_max_id lock poisoned");
        let rows = if let Some(pinned_max_id) = pinned {
            let pinned_rows = spool.peek_batch_up_to(pinned_max_id, self.batch_size)?;
            if pinned_rows.is_empty() {
                *self
                    .in_flight_max_id
                    .lock()
                    .expect("in_flight_max_id lock poisoned") = None;
                spool.peek_batch(self.batch_size)?
            } else {
                pinned_rows
            }
        } else {
            spool.peek_batch(self.batch_size)?
        };
        let (max_id, events, spool_depth) = if rows.is_empty() {
            let needs_heartbeat = {
                let guard = self.last_contact.lock().expect("heartbeat lock poisoned");
                guard.is_none_or(|ts| ts.elapsed() >= HEARTBEAT_INTERVAL)
            };
            if !needs_heartbeat {
                return Ok(0);
            }
            (None, Vec::new(), 0)
        } else {
            let max_id = rows.last().unwrap().0;
            *self
                .in_flight_max_id
                .lock()
                .expect("in_flight_max_id lock poisoned") = Some(max_id);
            let events: Vec<_> = rows.into_iter().map(|(_, ev)| ev).collect();
            let spool_depth = spool
                .depth()
                .unwrap_or(0)
                .saturating_sub(events.len() as u64);
            (Some(max_id), events, spool_depth)
        };

        let payload = BatchPayload {
            agent_id: self.agent_id.clone(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            spool_depth,
            batch_id: max_id.map(|id| id.max(0) as u64),
            events,
        };
        let json = serde_json::to_vec(&payload)?;
        let compressed = zstd::encode_all(&json[..], 3)?;

        let url = format!("{}/ingest/v1/batch", self.hub_url);
        let mut req = self
            .client
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .header(CONTENT_ENCODING, "zstd")
            .body(compressed);
        if !self.token.is_empty() {
            req = req.header(AUTHORIZATION, format!("Bearer {}", self.token));
        }

        let resp = req.send().await?.error_for_status()?;
        let ack: BatchAck = resp.json().await?;
        if ack.dropped == 0
            && let Some(id) = max_id
        {
            spool.ack_up_to(id)?;
            *self
                .in_flight_max_id
                .lock()
                .expect("in_flight_max_id lock poisoned") = None;
        }
        *self.last_contact.lock().expect("heartbeat lock poisoned") = Some(Instant::now());
        Ok(ack.accepted)
    }
}
