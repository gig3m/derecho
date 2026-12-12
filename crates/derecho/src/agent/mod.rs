pub mod listener;
pub mod shipper;
pub mod spool;
pub mod tailer;

use crate::agent::shipper::HubShipper;
use crate::agent::spool::LocalSpool;
use crate::agent::tailer::{TailCursor, TailState, poll_log_source};
use derecho_core::config::Config;
use derecho_core::geo::{GeoIpHolder, GeoIpResolver};
use derecho_core::hash::DailySaltStore;
use derecho_core::storage::SqliteStore;
use derecho_core::storage::intake::{self, Admission, Origin};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

/// Run `derecho agent` loop: sync daily salts from hub, tail configured logs into bounded
/// local spool, and ship compressed batches to `hub_url` with backoff on errors.
pub async fn run_agent(
    config: Arc<Config>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> anyhow::Result<()> {
    let spool = Arc::new(LocalSpool::open(
        &config.agent.spool_path,
        config.agent.spool_max_mb,
    )?);
    let shipper = HubShipper::new(&config.agent)?;
    let salts = Arc::new(DailySaltStore::new());
    let initial_geo = config.agent.geoip_db_path.as_deref().and_then(|p| {
        let resolved_asn = config.agent.asn_db_path.clone().or_else(|| {
            let sibling = p.parent()?.join("dbip-asn-lite.mmdb");
            sibling.exists().then_some(sibling)
        });
        match GeoIpResolver::open_with_asn(p, resolved_asn.as_deref()) {
            Ok(r) => {
                tracing::info!(
                    path = %p.display(),
                    asn = ?resolved_asn.as_ref().map(|a| a.display().to_string()),
                    "loaded GeoIP database"
                );
                Some(r)
            }
            Err(e) => {
                tracing::warn!(error = %e, path = %p.display(), "failed to load GeoIP database");
                None
            }
        }
    });
    let initial_ver = config
        .agent
        .geoip_db_path
        .as_deref()
        .and_then(crate::updater::read_geoip_stamp);
    let geo = GeoIpHolder::new(initial_geo, initial_ver);
    if config.agent.auto_update_geoip
        && let Some(geo_path) = config.agent.geoip_db_path.clone()
    {
        crate::updater::spawn_geoip_auto_updater(
            geo_path,
            config.agent.asn_db_path.clone(),
            geo.clone(),
        );
    }

    // Shared live config updated from hub `/ingest/v1/sites` so Day-2 DB sites work on remote
    // agents for log host-routing, `ignore_paths`, salt sync, and local `/_d` authorization.
    let live_config = Arc::new(std::sync::RwLock::new(config.clone()));

    // Optional local first-party HTTP/Unix listener for on-box JS & pixel collection.
    let mut listener_task: Option<tokio::task::JoinHandle<anyhow::Result<()>>> =
        config.agent.listen.clone().map(|addr| {
            let l_cfg = live_config.clone();
            let l_salts = salts.clone();
            let l_geo = geo.clone();
            let l_spool = spool.clone();
            let l_shutdown = shutdown.clone();
            tokio::spawn(async move {
                listener::run_agent_listener(addr, l_cfg, l_salts, l_geo, l_spool, l_shutdown).await
            })
        });

    // Load saved checkpoints from spool.
    let mut states: HashMap<String, TailState> = HashMap::new();
    for src in &config.agent.sources {
        let key = src.path.to_string_lossy().to_string();
        if let Some((inode, offset)) = spool.get_checkpoint(&key)? {
            states.insert(
                key,
                TailState {
                    cursor: TailCursor { inode, offset },
                    open_file: None,
                },
            );
        }
    }

    let poll_interval = Duration::from_millis(config.agent.flush_interval_ms.clamp(100, 10_000));
    let mut backoff_secs: u64 = 0;

    loop {
        // Sync hub site catalog (TOML + DB sites) periodically so remote agents learn Day-2
        // sites automatically without SSH or restarts.
        match shipper.sync_sites().await {
            Ok(Some(hub_sites)) => {
                let mut merged = (*config).clone();
                for hs in hub_sites {
                    if let Some(existing) = merged.sites.iter_mut().find(|s| s.id == hs.id) {
                        for d in hs.domains {
                            if !existing.domains.iter().any(|x| x.eq_ignore_ascii_case(&d)) {
                                existing.domains.push(d);
                            }
                        }
                        for p in hs.ignore_paths {
                            if !existing.ignore_paths.iter().any(|x| x == &p) {
                                existing.ignore_paths.push(p);
                            }
                        }
                    } else {
                        merged.sites.push(hs);
                    }
                }
                *live_config.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(merged);
            }
            Ok(None) => {}
            Err(e) => {
                tracing::debug!(error = %e, "hub site catalog sync deferred");
            }
        }

        let active_cfg = live_config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        // Sync salts for configured + hub-synced sites and default source sites.
        for site in &active_cfg.sites {
            if let Err(e) = shipper.sync_salt(&site.id, &salts).await {
                tracing::debug!(error = %e, site_id = %site.id, "salt sync deferred");
            }
        }
        for src in &active_cfg.agent.sources {
            if let Err(e) = shipper.sync_salt(&src.default_site_id, &salts).await {
                tracing::debug!(error = %e, site_id = %src.default_site_id, "salt sync deferred");
            }
        }
        if let Err(e) = shipper.sync_bot_ips().await {
            tracing::debug!(error = %e, "AI crawler IP sync deferred");
        }
        if let Err(e) = shipper.sync_catalog().await {
            tracing::debug!(error = %e, "agent catalog sync deferred");
        }

        // Poll all configured log sources. Only advance cursor/checkpoint if spool write succeeds.
        // Note: `sync_salt` above runs before every poll pass, so healthy agents always have today's
        // hub salt before tailing; we intentionally do NOT gate polling on `default_site_id`'s salt
        // so host-routed multi-site logs (without a `default` site) and offline spooling both work.
        let active_geo = geo.load();
        for src in &active_cfg.agent.sources {
            let key = src.path.to_string_lossy().to_string();
            let prev = states.get(&key);
            match poll_log_source(src, prev, &active_cfg, &salts, active_geo.as_deref()) {
                Ok((events, next)) => {
                    let cursor = next.cursor;
                    if events.is_empty() && prev.is_some_and(|p| p.cursor == cursor) {
                        states.insert(key, next);
                        continue;
                    }
                    match spool.push_poll(&events, &key, cursor.inode, cursor.offset) {
                        Ok(_) => {
                            states.insert(key, next);
                        }
                        Err(e) => tracing::warn!(error=%e,"failed to persist poll; holding cursor"),
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    tracing::debug!(path = %key, "log file not yet created");
                }
                Err(e) => {
                    tracing::warn!(error = %e, path = %key, "failed to poll log source");
                }
            }
        }

        // Ship spooled batches to hub (bounded drain so backlogs & >250 req/s traffic catch up fast).
        let batch_cap = config.agent.batch_size.max(1);
        for _ in 0..10 {
            if *shutdown.borrow() {
                break;
            }
            match shipper.ship_once(&spool).await {
                Ok(sent) => {
                    backoff_secs = 0;
                    if sent > 0 {
                        tracing::debug!(sent, "shipped batch to hub");
                    }
                    if sent < batch_cap {
                        break;
                    }
                }
                Err(e) => {
                    backoff_secs = if backoff_secs == 0 {
                        2
                    } else {
                        (backoff_secs * 2).min(30)
                    };
                    tracing::warn!(error = %e, backoff_secs, "hub ship failed; events remain spooled");
                    break;
                }
            }
        }

        let wait = if backoff_secs > 0 {
            Duration::from_secs(backoff_secs)
        } else {
            poll_interval
        };

        // Surface any fatal local-listener exit immediately instead of running silently degraded.
        if let Some(handle) = listener_task.as_mut()
            && handle.is_finished()
        {
            let h = listener_task.take().unwrap();
            h.await??;
        }

        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = shutdown.changed() => {
                if *shutdown.borrow() {
                    // Wait for listener to stop accepting & flush queued beacons before final ship.
                    if let Some(h) = listener_task.take() {
                        let _ = h.await;
                    }
                    let _ = shipper.ship_once(&spool).await;
                    break;
                }
            }
        }
    }

    Ok(())
}

/// Run local log tailing directly into `SqliteStore` for `standalone` mode (zero network hop),
/// persisting file checkpoints atomically with inbox rows. Import old spool cursors on upgrade.
pub async fn run_standalone_tailers(
    config: Arc<Config>,
    catalog: derecho_core::catalog::RuntimeCatalog,
    store: Arc<SqliteStore>,
    salts: Arc<DailySaltStore>,
    geo: GeoIpHolder,
) {
    if config.agent.sources.is_empty() {
        return;
    }
    let mut delay = Duration::from_secs(1);
    let mut states = loop {
        match load_standalone_checkpoints(&config, &store).await {
            Ok(loaded) => break loaded,
            Err(e) => {
                tracing::error!(error=%e, retry_secs=delay.as_secs(), "standalone log collection paused until checkpoints are readable");
                tokio::time::sleep(delay).await;
                delay = (delay * 2).min(Duration::from_secs(60));
            }
        }
    };

    let interval = Duration::from_millis(config.agent.flush_interval_ms.clamp(200, 10_000));

    loop {
        let active_geo = geo.load();
        let mut tick_cfg = (*config).clone();
        tick_cfg.sites = catalog.site_configs();
        for src in &config.agent.sources {
            let key = src.path.to_string_lossy().to_string();
            let prev = states.get(&key);
            match poll_log_source(src, prev, &tick_cfg, &salts, active_geo.as_deref()) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    tracing::debug!(path=%key,"standalone source not present")
                }
                Err(e) => tracing::warn!(error=%e,path=%key,"failed to poll standalone source"),
                Ok((events, next)) => {
                    if events.is_empty() && prev.is_some_and(|p| p.cursor == next.cursor) {
                        states.insert(key, next);
                        continue;
                    }
                    let cursor = next.cursor;
                    let origin = Origin::log(&key, cursor.inode, cursor.offset);
                    if store.writer().admit(origin, events).await == Admission::Stored {
                        states.insert(key, next);
                    } else {
                        tracing::warn!(path = %key, "inbox unavailable; holding standalone log cursor");
                    }
                }
            }
        }
        tokio::time::sleep(interval).await;
    }
}

async fn load_standalone_checkpoints(
    config: &Config,
    store: &SqliteStore,
) -> anyhow::Result<HashMap<String, TailState>> {
    let mut states = HashMap::new();
    let mut legacy = None;
    for src in &config.agent.sources {
        let key = src.path.to_string_lossy().to_string();
        let saved = {
            let db = store.read_conn()?;
            intake::checkpoint(&db, &key)?
        };
        let cursor = match saved {
            Some(cursor) => Some(cursor),
            None if config.agent.spool_path.try_exists()? => {
                if legacy.is_none() {
                    legacy = Some(LocalSpool::open(
                        &config.agent.spool_path,
                        config.agent.spool_max_mb,
                    )?);
                }
                let saved = legacy.as_ref().unwrap().get_checkpoint(&key)?;
                if let Some((inode, offset)) = saved
                    && store
                        .writer()
                        .admit(Origin::log(&key, inode, offset), Vec::new())
                        .await
                        != Admission::Stored
                {
                    anyhow::bail!("could not migrate standalone cursor");
                }
                saved
            }
            None => None,
        };
        if let Some((inode, offset)) = cursor {
            states.insert(
                key,
                TailState {
                    cursor: TailCursor { inode, offset },
                    open_file: None,
                },
            );
        }
    }
    Ok(states)
}
