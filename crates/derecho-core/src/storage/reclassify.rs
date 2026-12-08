use crate::agents::{
    AddressPolicy, catalog_version, classify_ua_products, lookup_by_signer, role_for_agent,
};
use crate::storage::writer::MAX_UNRECOGNISED_SIGNERS_PER_SITE_HOUR;
use crate::wire::{AddressCheck, ClassificationBasis, SignatureStatus, TrafficKind};
use chrono::Utc;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub const DEFAULT_RECLASSIFY_BATCH_SIZE: usize = 1000;

#[derive(Debug, Clone)]
pub struct ReclassifyOptions {
    pub site_id: Option<String>,
    pub dry_run: bool,
    pub retention_days: u32,
    pub batch_size: usize,
}

impl Default for ReclassifyOptions {
    fn default() -> Self {
        Self {
            site_id: None,
            dry_run: false,
            retention_days: 90,
            batch_size: DEFAULT_RECLASSIFY_BATCH_SIZE,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReclassifyReport {
    pub target_catalog_version: String,
    pub dry_run: bool,
    pub scanned: usize,
    pub changed: usize,
    pub affected_hours: usize,
    pub affected_sites: Vec<String>,
    /// Counts of events that moved between audiences, keyed as `"<from>-><to>"`
    /// (e.g. `"junk->assistants"`, `"people->crawlers"`).
    pub audience_moves: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Audience {
    People,
    Assistants,
    Crawlers,
    Junk,
}

impl Audience {
    fn as_str(self) -> &'static str {
        match self {
            Self::People => "people",
            Self::Assistants => "assistants",
            Self::Crawlers => "crawlers",
            Self::Junk => "junk",
        }
    }
}

fn audience_of(
    traffic_kind: &str,
    bot_name: Option<&str>,
    basis: Option<ClassificationBasis>,
) -> Audience {
    if traffic_kind == "human" {
        return Audience::People;
    }
    if traffic_kind == "ai_crawler" {
        let effective_basis = basis.unwrap_or(ClassificationBasis::Declared);
        if !effective_basis.counts_as_ai_audience() {
            return Audience::Junk;
        }
        let name = bot_name.unwrap_or("");
        if role_for_agent(name).is_assistant() {
            return Audience::Assistants;
        }
        return Audience::Crawlers;
    }
    Audience::Junk
}

struct StoredRow {
    id: i64,
    site_id: String,
    ts: i64,
    traffic_kind: String,
    bot_name: Option<String>,
    agent_id: Option<String>,
    basis: Option<ClassificationBasis>,
    signer: Option<String>,
    signature: Option<SignatureStatus>,
    ua_products: Option<String>,
    address_check: Option<AddressCheck>,
}

struct DerivedVerdict {
    traffic_kind: &'static str,
    bot_name: Option<String>,
    agent_id: Option<String>,
    basis: ClassificationBasis,
}

fn rederive_verdict(row: &StoredRow) -> Option<DerivedVerdict> {
    // Already cryptographically verified — never downgrade.
    if row.basis == Some(ClassificationBasis::Signed) {
        return None;
    }

    // 1. Evaluate `ua_products` against rungs 2-4 first so AddressVerified / Impersonated
    //    verdicts are never overwritten by a weaker signer fallback.
    if let Some(ref raw_products) = row.ua_products {
        let products: Vec<String> = raw_products
            .split_whitespace()
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        if let Some(m) = classify_ua_products(&products) {
            let canonical_existing = row
                .bot_name
                .as_deref()
                .map(|b| b.strip_prefix("Impersonating ").unwrap_or(b));
            let same_agent = row.agent_id.as_deref() == Some(m.id.as_str())
                || canonical_existing == Some(m.name.as_str());

            if m.kind == TrafficKind::AiCrawler {
                let addr = if same_agent {
                    row.address_check.unwrap_or(AddressCheck::NoRange)
                } else {
                    AddressCheck::NoRange
                };
                return match addr {
                    AddressCheck::InRange => Some(DerivedVerdict {
                        traffic_kind: "ai_crawler",
                        bot_name: Some(m.name),
                        agent_id: Some(m.id),
                        basis: ClassificationBasis::AddressVerified,
                    }),
                    AddressCheck::OutOfRange if m.address_policy == AddressPolicy::Strict => {
                        Some(DerivedVerdict {
                            traffic_kind: "bot",
                            bot_name: Some(format!("Impersonating {}", m.name)),
                            agent_id: Some(m.id),
                            basis: ClassificationBasis::Impersonated,
                        })
                    }
                    _ => Some(DerivedVerdict {
                        traffic_kind: "ai_crawler",
                        bot_name: Some(m.name),
                        agent_id: Some(m.id),
                        basis: ClassificationBasis::Declared,
                    }),
                };
            } else {
                return Some(DerivedVerdict {
                    traffic_kind: "bot",
                    bot_name: Some(m.name),
                    agent_id: Some(m.id),
                    basis: ClassificationBasis::Declared,
                });
            }
        }
    }

    // 2. A past unverified signature from a signer added to the catalog later cannot be
    //    re-verified (signature evidence was discarded), so attribute it with basis `declared`.
    //    Never promote an `invalid` (failed cryptographic check) signature.
    if row.signature == Some(SignatureStatus::Unverified)
        && let Some(ref signer) = row.signer
        && let Some(entry) = lookup_by_signer(signer)
    {
        return Some(DerivedVerdict {
            traffic_kind: entry.traffic_kind().as_str(),
            bot_name: Some(entry.name),
            agent_id: Some(entry.id),
            basis: ClassificationBasis::Declared,
        });
    }

    None
}

/// Re-derive verdicts for `raw_events` inside retention whose `catalog_version` is older than
/// the active catalog, and rebuild affected hourly rollups so they equal a from-scratch rebuild.
/// Runs in bounded batches; idempotent and resumable.
pub fn reclassify_events(
    conn: &mut Connection,
    opts: &ReclassifyOptions,
) -> rusqlite::Result<ReclassifyReport> {
    let target_ver = catalog_version();
    let batch_size = opts.batch_size.max(1) as i64;
    let now = Utc::now().timestamp();
    let cutoff_ts = if opts.retention_days == 0 {
        i64::MIN
    } else {
        // Round up to the next full hour boundary so a partially-pruned boundary hour is never
        // rebuilt from incomplete `raw_events`.
        let raw_cutoff = now - (opts.retention_days as i64) * 86_400;
        raw_cutoff - raw_cutoff.rem_euclid(3600) + 3600
    };

    let mut last_id: i64 = 0;
    let mut scanned = 0usize;
    let mut changed = 0usize;
    let mut affected_hours: BTreeSet<(String, i64)> = BTreeSet::new();
    let mut site_changed_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut site_affected_hours: BTreeMap<String, BTreeSet<i64>> = BTreeMap::new();
    let mut audience_moves: BTreeMap<String, usize> = BTreeMap::new();

    loop {
        let batch: Vec<StoredRow> = {
            if let Some(ref site_id) = opts.site_id {
                let mut stmt = conn.prepare_cached(
                    "SELECT id, site_id, ts, traffic_kind, bot_name, agent_id, basis, signer, signature, ua_products, address_check
                     FROM raw_events
                     WHERE id > ?1 AND ts >= ?2 AND site_id = ?3
                       AND (catalog_version IS NULL OR catalog_version != ?4)
                     ORDER BY id ASC
                     LIMIT ?5",
                )?;
                let rows = stmt.query_map(
                    params![last_id, cutoff_ts, site_id, target_ver, batch_size],
                    map_stored_row,
                )?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            } else {
                let mut stmt = conn.prepare_cached(
                    "SELECT id, site_id, ts, traffic_kind, bot_name, agent_id, basis, signer, signature, ua_products, address_check
                     FROM raw_events
                     WHERE id > ?1 AND ts >= ?2
                       AND (catalog_version IS NULL OR catalog_version != ?3)
                     ORDER BY id ASC
                     LIMIT ?4",
                )?;
                let rows = stmt.query_map(
                    params![last_id, cutoff_ts, target_ver, batch_size],
                    map_stored_row,
                )?;
                rows.collect::<rusqlite::Result<Vec<_>>>()?
            }
        };

        if batch.is_empty() {
            break;
        }

        last_id = batch.last().map(|r| r.id).unwrap_or(last_id);
        scanned += batch.len();

        let mut updates: Vec<(i64, Option<DerivedVerdict>)> = Vec::with_capacity(batch.len());
        let mut batch_hours: BTreeSet<(String, i64)> = BTreeSet::new();

        for row in &batch {
            let derived = rederive_verdict(row);
            let is_changed = match &derived {
                Some(d) => {
                    row.traffic_kind != d.traffic_kind
                        || row.bot_name != d.bot_name
                        || row.agent_id != d.agent_id
                        || row.basis != Some(d.basis)
                }
                None => false,
            };

            if is_changed && let Some(ref d) = derived {
                changed += 1;
                let from_aud = audience_of(&row.traffic_kind, row.bot_name.as_deref(), row.basis);
                let to_aud = audience_of(d.traffic_kind, d.bot_name.as_deref(), Some(d.basis));
                if from_aud != to_aud {
                    let key = format!("{}->{}", from_aud.as_str(), to_aud.as_str());
                    *audience_moves.entry(key).or_insert(0) += 1;
                }
                let hour_ts = row.ts - row.ts.rem_euclid(3600);
                batch_hours.insert((row.site_id.clone(), hour_ts));
                affected_hours.insert((row.site_id.clone(), hour_ts));
                *site_changed_counts.entry(row.site_id.clone()).or_insert(0) += 1;
                site_affected_hours
                    .entry(row.site_id.clone())
                    .or_default()
                    .insert(hour_ts);
                updates.push((row.id, derived));
            } else {
                updates.push((row.id, None));
            }
        }

        if !opts.dry_run {
            let tx = conn.transaction()?;
            {
                let mut upd_changed = tx.prepare_cached(
                    "UPDATE raw_events
                     SET traffic_kind = ?1,
                         bot_name = ?2,
                         agent_id = ?3,
                         basis = ?4,
                         ai_referral = CASE WHEN ?1 = 'human' THEN ai_referral ELSE NULL END,
                         catalog_version = ?5
                     WHERE id = ?6",
                )?;
                let mut upd_ver =
                    tx.prepare_cached("UPDATE raw_events SET catalog_version = ?1 WHERE id = ?2")?;
                for (id, derived) in updates {
                    if let Some(d) = derived {
                        upd_changed.execute(params![
                            d.traffic_kind,
                            d.bot_name,
                            d.agent_id,
                            d.basis.as_str(),
                            target_ver,
                            id,
                        ])?;
                    } else {
                        upd_ver.execute(params![target_ver, id])?;
                    }
                }
            }
            // Rebuild affected hours inside the same transaction as this batch's raw_events
            // updates so any crash or interruption leaves rollups consistent and resumable.
            for (site_id, hour_ts) in &batch_hours {
                rebuild_hour_rollups_in_tx(&tx, site_id, *hour_ts)?;
            }
            tx.commit()?;
        }
    }

    if !opts.dry_run && changed > 0 {
        let tx = conn.transaction()?;
        {
            let mut ann_stmt = tx.prepare_cached(
                "INSERT INTO site_annotations (site_id, ts, label, kind, note)
                 VALUES (?1, ?2, ?3, 'catalog', ?4)",
            )?;
            let label = format!("Catalog reclassified ({target_ver})");
            for (site_id, site_cnt) in &site_changed_counts {
                let hrs = site_affected_hours.get(site_id).map_or(0, BTreeSet::len);
                let note = format!("{site_cnt} event(s) updated across {hrs} hour(s)");
                ann_stmt.execute(params![site_id, now, label, note])?;
            }
        }
        tx.commit()?;
    }

    Ok(ReclassifyReport {
        target_catalog_version: target_ver,
        dry_run: opts.dry_run,
        scanned,
        changed,
        affected_hours: affected_hours.len(),
        affected_sites: site_changed_counts.into_keys().collect(),
        audience_moves,
    })
}

fn map_stored_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<StoredRow> {
    let basis_raw: Option<String> = r.get(6)?;
    let sig_raw: Option<String> = r.get(8)?;
    let addr_raw: Option<String> = r.get(10)?;
    Ok(StoredRow {
        id: r.get(0)?,
        site_id: r.get(1)?,
        ts: r.get(2)?,
        traffic_kind: r.get(3)?,
        bot_name: r.get(4)?,
        agent_id: r.get(5)?,
        basis: basis_raw
            .as_deref()
            .and_then(ClassificationBasis::from_str_opt),
        signer: r.get(7)?,
        signature: sig_raw.as_deref().and_then(SignatureStatus::from_str_opt),
        ua_products: r.get(9)?,
        address_check: addr_raw.as_deref().and_then(AddressCheck::from_str_opt),
    })
}

/// Rebuild all hourly rollup tables for a single `(site_id, hour_ts)` from `raw_events`
/// inside a single transaction so rollups equal a from-scratch rebuild.
pub fn rebuild_hour_rollups(
    conn: &mut Connection,
    site_id: &str,
    hour_ts: i64,
) -> rusqlite::Result<()> {
    let tx = conn.transaction()?;
    rebuild_hour_rollups_in_tx(&tx, site_id, hour_ts)?;
    tx.commit()?;
    Ok(())
}

fn rebuild_hour_rollups_in_tx(
    tx: &rusqlite::Transaction<'_>,
    site_id: &str,
    hour_ts: i64,
) -> rusqlite::Result<()> {
    let hour_end = hour_ts + 3600;

    for table in [
        "stats_hourly",
        "stats_referrers_hourly",
        "stats_ai_crawlers_hourly",
        "stats_bots_hourly",
        "stats_geo_hourly",
        "stats_events_hourly",
        "stats_geo_locations_hourly",
        "stats_clients_hourly",
        "stats_campaigns_hourly",
    ] {
        let sql = format!("DELETE FROM {table} WHERE site_id = ?1 AND hour_ts = ?2");
        tx.execute(&sql, params![site_id, hour_ts])?;
    }

    #[allow(clippy::type_complexity)]
    let raw_rows: Vec<(
        String,
        i64,
        i64,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        Option<String>,
        Option<String>,
    )> = {
        let mut stmt = tx.prepare_cached(
            "SELECT path, status, bytes, referrer_host, traffic_kind, bot_name, ai_referral,
                    country, region, city, browser, os, device,
                    utm_source, utm_medium, utm_campaign, source, event_name, basis
             FROM raw_events
             WHERE site_id = ?1 AND ts >= ?2 AND ts < ?3",
        )?;
        let mapped = stmt.query_map(params![site_id, hour_ts, hour_end], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
                r.get(6)?,
                r.get(7)?,
                r.get(8)?,
                r.get(9)?,
                r.get(10)?,
                r.get(11)?,
                r.get(12)?,
                r.get(13)?,
                r.get(14)?,
                r.get(15)?,
                r.get(16)?,
                r.get(17)?,
                r.get(18)?,
            ))
        })?;
        mapped.collect::<rusqlite::Result<Vec<_>>>()?
    };

    {
        let mut hourly_stmt = tx.prepare_cached(
            "INSERT INTO stats_hourly (
                site_id, hour_ts, path, pageviews, hybrid_views, js_only_views, server_only_views
             ) VALUES (?1, ?2, ?3, 1, ?4, ?5, ?6)
             ON CONFLICT(site_id, hour_ts, path) DO UPDATE SET
                 pageviews = stats_hourly.pageviews + 1,
                 hybrid_views = stats_hourly.hybrid_views + excluded.hybrid_views,
                 js_only_views = stats_hourly.js_only_views + excluded.js_only_views,
                 server_only_views = stats_hourly.server_only_views + excluded.server_only_views",
        )?;
        let mut ref_stmt = tx.prepare_cached(
            "INSERT INTO stats_referrers_hourly (site_id, hour_ts, referrer_host, ai_referral, hits)
             VALUES (?1, ?2, ?3, ?4, 1)
             ON CONFLICT(site_id, hour_ts, referrer_host, ai_referral) DO UPDATE SET
                 hits = stats_referrers_hourly.hits + 1",
        )?;
        let mut ai_crawler_stmt = tx.prepare_cached(
            "INSERT INTO stats_ai_crawlers_hourly (
                site_id, hour_ts, bot_name, status_class, hits, bytes,
                verified_hits, spoofed_hits,
                signed_hits, address_verified_hits, declared_hits, impersonated_hits
             ) VALUES (?1, ?2, ?3, ?4, 1, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(site_id, hour_ts, bot_name, status_class) DO UPDATE SET
                 hits = stats_ai_crawlers_hourly.hits + 1,
                 bytes = stats_ai_crawlers_hourly.bytes + excluded.bytes,
                 verified_hits = stats_ai_crawlers_hourly.verified_hits + excluded.verified_hits,
                 spoofed_hits = stats_ai_crawlers_hourly.spoofed_hits + excluded.spoofed_hits,
                 signed_hits = stats_ai_crawlers_hourly.signed_hits + excluded.signed_hits,
                 address_verified_hits = stats_ai_crawlers_hourly.address_verified_hits + excluded.address_verified_hits,
                 declared_hits = stats_ai_crawlers_hourly.declared_hits + excluded.declared_hits,
                 impersonated_hits = stats_ai_crawlers_hourly.impersonated_hits + excluded.impersonated_hits",
        )?;
        let mut custom_event_stmt = tx.prepare_cached(
            "INSERT INTO stats_events_hourly (site_id, hour_ts, event_name, hits)
             VALUES (?1, ?2, ?3, 1)
             ON CONFLICT(site_id, hour_ts, event_name) DO UPDATE SET
                 hits = stats_events_hourly.hits + 1",
        )?;
        let mut bot_stmt = tx.prepare_cached(
            "INSERT INTO stats_bots_hourly (site_id, hour_ts, bot_name, hits)
             VALUES (?1, ?2, ?3, 1)
             ON CONFLICT(site_id, hour_ts, bot_name) DO UPDATE SET
                 hits = stats_bots_hourly.hits + 1",
        )?;
        let mut geo_stmt = tx.prepare_cached(
            "INSERT INTO stats_geo_hourly (site_id, hour_ts, country, hits)
             VALUES (?1, ?2, ?3, 1)
             ON CONFLICT(site_id, hour_ts, country) DO UPDATE SET
                 hits = stats_geo_hourly.hits + 1",
        )?;
        let mut geo_loc_stmt = tx.prepare_cached(
            "INSERT INTO stats_geo_locations_hourly (site_id, hour_ts, country, region, city, hits)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)
             ON CONFLICT(site_id, hour_ts, country, region, city) DO UPDATE SET
                 hits = stats_geo_locations_hourly.hits + 1",
        )?;
        let mut client_stmt = tx.prepare_cached(
            "INSERT INTO stats_clients_hourly (site_id, hour_ts, browser, os, device, hits)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)
             ON CONFLICT(site_id, hour_ts, browser, os, device) DO UPDATE SET
                 hits = stats_clients_hourly.hits + 1",
        )?;
        let mut campaign_stmt = tx.prepare_cached(
            "INSERT INTO stats_campaigns_hourly (site_id, hour_ts, utm_source, utm_medium, utm_campaign, hits)
             VALUES (?1, ?2, ?3, ?4, ?5, 1)
             ON CONFLICT(site_id, hour_ts, utm_source, utm_medium, utm_campaign) DO UPDATE SET
                 hits = stats_campaigns_hourly.hits + 1",
        )?;

        let mut unrecognised_signers: HashSet<String> = HashSet::new();

        for (
            path,
            status,
            bytes,
            referrer_host,
            traffic_kind,
            bot_name,
            ai_referral,
            country,
            region,
            city,
            browser,
            os,
            device,
            utm_source,
            utm_medium,
            utm_campaign,
            source,
            event_name,
            basis_raw,
        ) in raw_rows
        {
            let basis = basis_raw
                .as_deref()
                .and_then(ClassificationBasis::from_str_opt);

            match traffic_kind.as_str() {
                "human" => {
                    let is_server_like = source == "server" || source == "pixel";
                    if status >= 500
                        || ((status >= 400 || ((300..400).contains(&status) && status != 304))
                            && is_server_like)
                    {
                        continue;
                    }
                    if let Some(ref ev_name) = event_name {
                        custom_event_stmt.execute(params![site_id, hour_ts, ev_name])?;
                    } else {
                        let hybrid = (source == "hybrid") as i64;
                        let js_only = (source == "js") as i64;
                        let server_only = is_server_like as i64;
                        hourly_stmt.execute(params![
                            site_id,
                            hour_ts,
                            path,
                            hybrid,
                            js_only,
                            server_only,
                        ])?;

                        if let Some(ref host) = referrer_host {
                            ref_stmt.execute(params![
                                site_id,
                                hour_ts,
                                host,
                                ai_referral.as_deref().unwrap_or(""),
                            ])?;
                        } else if let Some(ref ai_ref) = ai_referral {
                            ref_stmt.execute(params![site_id, hour_ts, "(direct)", ai_ref])?;
                        }

                        if let Some(ref cc) = country {
                            geo_stmt.execute(params![site_id, hour_ts, cc])?;
                            geo_loc_stmt.execute(params![
                                site_id,
                                hour_ts,
                                cc,
                                region.as_deref().unwrap_or(""),
                                city.as_deref().unwrap_or(""),
                            ])?;
                        }

                        if browser.is_some() || os.is_some() || device.is_some() {
                            client_stmt.execute(params![
                                site_id,
                                hour_ts,
                                browser.as_deref().unwrap_or(""),
                                os.as_deref().unwrap_or(""),
                                device.as_deref().unwrap_or(""),
                            ])?;
                        }

                        if utm_source.is_some() || utm_medium.is_some() || utm_campaign.is_some() {
                            campaign_stmt.execute(params![
                                site_id,
                                hour_ts,
                                utm_source.as_deref().unwrap_or(""),
                                utm_medium.as_deref().unwrap_or(""),
                                utm_campaign.as_deref().unwrap_or(""),
                            ])?;
                        }
                    }
                }
                "ai_crawler" => {
                    let status_class = (status / 100) * 100;
                    let eff_basis = match basis {
                        Some(
                            b @ (ClassificationBasis::Signed
                            | ClassificationBasis::AddressVerified
                            | ClassificationBasis::Declared
                            | ClassificationBasis::Impersonated),
                        ) => b,
                        _ => ClassificationBasis::Declared,
                    };
                    let signed = (eff_basis == ClassificationBasis::Signed) as i64;
                    let addr_ver = (eff_basis == ClassificationBasis::AddressVerified) as i64;
                    let declared = (eff_basis == ClassificationBasis::Declared) as i64;
                    let impersonated = (eff_basis == ClassificationBasis::Impersonated) as i64;
                    let verified = (signed > 0 || addr_ver > 0) as i64;
                    let spoofed = impersonated;
                    ai_crawler_stmt.execute(params![
                        site_id,
                        hour_ts,
                        bot_name.as_deref().unwrap_or("UnknownAI"),
                        status_class,
                        bytes,
                        verified,
                        spoofed,
                        signed,
                        addr_ver,
                        declared,
                        impersonated,
                    ])?;
                }
                _ => {
                    if basis == Some(ClassificationBasis::Impersonated) {
                        let status_class = (status / 100) * 100;
                        let raw_name = bot_name.as_deref().unwrap_or("UnknownAI");
                        let canonical = raw_name.strip_prefix("Impersonating ").unwrap_or(raw_name);
                        ai_crawler_stmt.execute(params![
                            site_id,
                            hour_ts,
                            canonical,
                            status_class,
                            bytes,
                            0i64,
                            1i64,
                            0i64,
                            0i64,
                            0i64,
                            1i64,
                        ])?;
                    } else {
                        let mut label = bot_name.unwrap_or_else(|| "UnknownBot".to_string());
                        if basis == Some(ClassificationBasis::UnverifiedSignature)
                            && label.starts_with("Unrecognised signed agent (")
                            && label != "Unrecognised signed agent (other)"
                            && !unrecognised_signers.contains(&label)
                        {
                            if unrecognised_signers.len() >= MAX_UNRECOGNISED_SIGNERS_PER_SITE_HOUR
                            {
                                label = "Unrecognised signed agent (other)".to_string();
                            } else {
                                unrecognised_signers.insert(label.clone());
                            }
                        }
                        bot_stmt.execute(params![site_id, hour_ts, label])?;
                    }
                }
            }
        }
    }

    Ok(())
}
