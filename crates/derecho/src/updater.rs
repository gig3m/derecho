use crate::cli::upgrade::{DEFAULT_DL_BASE, MINISIGN_PUBLIC_KEY, verify_minisign_catalog};
use chrono::{Datelike, NaiveDate, Utc};
use derecho_core::agents::{
    AgentCatalog, address_feeds, catalog_signer_hosts, catalog_version, replace_feed_catalog,
    version_is_newer,
};
use derecho_core::botip::update_dynamic_bot_ips;
use derecho_core::geo::{GeoIpHolder, GeoIpResolver};
use derecho_core::storage::SqliteStore;
use derecho_core::storage::reclassify::ReclassifyOptions;
use derecho_core::webbotauth::{
    SignerKeySet, clear_host_signer_keys, current_signer_key_set, parse_jwk_directory,
    replace_signer_key_set, update_host_signer_keys,
};
use flate2::read::GzDecoder;
use rand::Rng;
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

const GEOIP_STAMP_FILE: &str = ".dbip-version";
const MAX_MMDB_DECOMPRESSED_BYTES: u64 = 250 * 1024 * 1024;
const MAX_CATALOG_BYTES: usize = 1024 * 1024;
const MAX_SIG_BYTES: usize = 4096;
const MAX_JWK_DIR_BYTES: usize = 256 * 1024;
const DAILY_INTERVAL: Duration = Duration::from_secs(86_400);

pub fn default_catalog_url() -> String {
    format!("{DEFAULT_DL_BASE}/catalog.json")
}

#[derive(Debug, Deserialize)]
struct PrefixFeed {
    #[serde(default)]
    prefixes: Vec<PrefixEntry>,
}

#[derive(Debug, Deserialize)]
struct PrefixEntry {
    #[serde(rename = "ipv4Prefix")]
    ipv4: Option<String>,
    #[serde(rename = "ipv6Prefix")]
    ipv6: Option<String>,
}

/// Extract IPv4 and IPv6 CIDR prefixes from an OpenAI/Perplexity/Google-style JSON feed.
pub fn parse_prefixes_json(raw: &str) -> Vec<String> {
    let Ok(feed) = serde_json::from_str::<PrefixFeed>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::with_capacity(feed.prefixes.len());
    for entry in feed.prefixes {
        if let Some(v4) = entry.ipv4 {
            out.push(v4);
        }
        if let Some(v6) = entry.ipv6 {
            out.push(v6);
        }
    }
    out
}

/// Read the `.dbip-version` stamp alongside `geo_path`, if present.
pub fn read_geoip_stamp(geo_path: &Path) -> Option<String> {
    let stamp_path = geo_path.parent()?.join(GEOIP_STAMP_FILE);
    std::fs::read_to_string(stamp_path)
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn current_and_prev_ym() -> (String, String) {
    let now = Utc::now().date_naive();
    let cur = format!("{:04}-{:02}", now.year(), now.month());
    let prev_date = NaiveDate::from_ymd_opt(now.year(), now.month(), 1)
        .and_then(|d| d.pred_opt())
        .unwrap_or(now);
    let prev = format!("{:04}-{:02}", prev_date.year(), prev_date.month());
    (cur, prev)
}

async fn download_and_decompress_mmdb(
    client: &Client,
    url: &str,
    dest_tmp: &Path,
) -> anyhow::Result<bool> {
    let mut resp = client.get(url).send().await?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(false);
    }
    if !resp.status().is_success() {
        anyhow::bail!("HTTP {} fetching {}", resp.status(), url);
    }

    let gz_tmp = dest_tmp.with_extension("gz.tmp");
    let mut gz_file = tokio::fs::File::create(&gz_tmp).await?;
    use tokio::io::AsyncWriteExt;
    while let Some(chunk) = resp.chunk().await? {
        gz_file.write_all(&chunk).await?;
    }
    gz_file.flush().await?;
    drop(gz_file);

    let gz_path = gz_tmp.clone();
    let out_path = dest_tmp.to_path_buf();
    let res = tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        let f = File::open(&gz_path)?;
        let mut decoder = GzDecoder::new(f).take(MAX_MMDB_DECOMPRESSED_BYTES + 1);
        let mut out = File::create(&out_path)?;
        let n = io::copy(&mut decoder, &mut out)?;
        if n > MAX_MMDB_DECOMPRESSED_BYTES {
            let _ = std::fs::remove_file(&out_path);
            anyhow::bail!("decompressed mmdb exceeded safety limit");
        }
        out.sync_all()?;
        Ok(())
    })
    .await?;

    let _ = tokio::fs::remove_file(&gz_tmp).await;
    res?;
    Ok(true)
}

/// Download, validate, and atomically replace DB-IP City Lite and sibling ASN Lite `.mmdb` files.
/// Returns `Ok(Some((resolver, version_tag)))` if updated, or `Ok(None)` if already current.
pub async fn update_geoip_files(
    geo_path: &Path,
    asn_path: Option<&Path>,
    force: bool,
) -> anyhow::Result<Option<(GeoIpResolver, String)>> {
    let (cur_ym, prev_ym) = current_and_prev_ym();
    let resolved_asn: PathBuf = asn_path.map(Path::to_path_buf).unwrap_or_else(|| {
        geo_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("dbip-asn-lite.mmdb")
    });

    if !force
        && geo_path.exists()
        && resolved_asn.exists()
        && read_geoip_stamp(geo_path).as_deref() == Some(cur_ym.as_str())
    {
        return Ok(None);
    }

    if let Some(parent) = geo_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    if let Some(parent) = resolved_asn.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }

    let client = Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent(format!("derecho/{}", env!("CARGO_PKG_VERSION")))
        .build()?;

    let city_tmp = geo_path.with_extension("mmdb.tmp");
    let asn_tmp = resolved_asn.with_extension("mmdb.tmp");

    let mut chosen_ym = None;
    for ym in [&cur_ym, &prev_ym] {
        if !force
            && geo_path.exists()
            && resolved_asn.exists()
            && read_geoip_stamp(geo_path).as_deref() == Some(ym.as_str())
        {
            return Ok(None);
        }
        let city_url = format!("https://download.db-ip.com/free/dbip-city-lite-{ym}.mmdb.gz");
        let asn_url = format!("https://download.db-ip.com/free/dbip-asn-lite-{ym}.mmdb.gz");
        let city_ok = download_and_decompress_mmdb(&client, &city_url, &city_tmp).await?;
        if !city_ok {
            continue;
        }
        let asn_ok = download_and_decompress_mmdb(&client, &asn_url, &asn_tmp).await?;
        if !asn_ok {
            let _ = std::fs::remove_file(&city_tmp);
            continue;
        }
        chosen_ym = Some(ym.clone());
        break;
    }

    let Some(ym) = chosen_ym else {
        anyhow::bail!("DB-IP Lite databases not found for {cur_ym} or {prev_ym}");
    };

    // Validate before swapping over the live files so a corrupt download can never break GeoIP.
    let validate_city = city_tmp.clone();
    let validate_asn = asn_tmp.clone();
    let validated = tokio::task::spawn_blocking(move || {
        GeoIpResolver::open_with_asn(&validate_city, Some(&validate_asn))
    })
    .await?;
    if let Err(e) = validated {
        let _ = std::fs::remove_file(&city_tmp);
        let _ = std::fs::remove_file(&asn_tmp);
        anyhow::bail!("downloaded mmdb failed validation: {e}");
    }

    std::fs::rename(&city_tmp, geo_path)?;
    std::fs::rename(&asn_tmp, &resolved_asn)?;
    if let Some(parent) = geo_path.parent() {
        let _ = std::fs::write(parent.join(GEOIP_STAMP_FILE), format!("{ym}\n"));
    }

    // Re-open mmap against the final renamed paths.
    let final_city = geo_path.to_path_buf();
    let final_asn = resolved_asn;
    let resolver = tokio::task::spawn_blocking(move || {
        GeoIpResolver::open_with_asn(&final_city, Some(&final_asn))
    })
    .await??;

    Ok(Some((resolver, ym)))
}

/// Load a previously verified agent catalog from disk on startup (no-op if absent or older than
/// the compiled-in floor so a binary upgrade is never downgraded by a stale cache).
pub fn load_cached_catalog(cache_path: &Path) -> Option<String> {
    let raw = std::fs::read_to_string(cache_path).ok()?;
    let catalog: AgentCatalog = serde_json::from_str(&raw).ok()?;
    if !version_is_newer(&catalog.version, &catalog_version()) {
        return None;
    }
    replace_feed_catalog(catalog).ok()
}

async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
    label: &str,
) -> anyhow::Result<Vec<u8>> {
    if let Some(len) = resp.content_length()
        && len > max_bytes as u64
    {
        anyhow::bail!("{label} exceeded {max_bytes} byte safety cap");
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            anyhow::bail!("{label} exceeded {max_bytes} byte safety cap");
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

/// Fetch, minisign-verify, and hot-swap the signed agent catalog feed.
/// Rejects unsigned, tampered, oversized, or invalid catalogs while preserving the active catalog.
pub async fn refresh_catalog_feed(
    catalog_url: &str,
    cache_path: Option<&Path>,
) -> anyhow::Result<String> {
    refresh_catalog_feed_with_key(catalog_url, cache_path, MINISIGN_PUBLIC_KEY).await
}

/// Same as `refresh_catalog_feed`, parameterized by minisign public key for testing.
pub async fn refresh_catalog_feed_with_key(
    catalog_url: &str,
    cache_path: Option<&Path>,
    pubkey_b64: &str,
) -> anyhow::Result<String> {
    let client = Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("derecho/{}", env!("CARGO_PKG_VERSION")))
        .build()?;

    let sig_url = format!("{catalog_url}.minisig");

    let body_resp = client.get(catalog_url).send().await?.error_for_status()?;
    let body_bytes = read_bounded_bytes(body_resp, MAX_CATALOG_BYTES, "catalog payload").await?;

    let sig_resp = client.get(&sig_url).send().await?.error_for_status()?;
    let sig_bytes = read_bounded_bytes(sig_resp, MAX_SIG_BYTES, "catalog signature").await?;
    let sig_text = std::str::from_utf8(&sig_bytes)
        .map_err(|e| anyhow::anyhow!("catalog signature is not valid UTF-8: {e}"))?;

    verify_minisign_catalog(&body_bytes, sig_text, pubkey_b64)?;

    let mut catalog: AgentCatalog = serde_json::from_slice(&body_bytes)
        .map_err(|e| anyhow::anyhow!("failed to parse verified agent catalog JSON: {e}"))?;
    let active_full = catalog_version();
    let active_base = active_full.split('+').next().unwrap_or(&active_full);
    let incoming_base = catalog
        .version
        .split('+')
        .next()
        .unwrap_or(&catalog.version);
    if incoming_base == active_base {
        return Ok(active_full);
    }
    if !version_is_newer(incoming_base, active_base) {
        anyhow::bail!("refusing agent catalog downgrade from {active_base} to {incoming_base}");
    }
    if catalog.updated_ts.is_none() {
        catalog.updated_ts = Some(Utc::now().timestamp());
    }
    let version =
        replace_feed_catalog(catalog).map_err(|e| anyhow::anyhow!("invalid agent catalog: {e}"))?;

    if let Some(path) = cache_path {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &body_bytes).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    Ok(version)
}

/// Fetch official AI crawler IP JSON feeds declared in the active agent catalog and update
/// the in-memory `DYNAMIC_BOT_IPS` table.
/// Returns the total number of valid CIDR prefixes loaded across all feeds.
pub async fn refresh_ai_crawler_ips() -> anyhow::Result<usize> {
    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("derecho/{}", env!("CARGO_PKG_VERSION")))
        .build()?;

    let feeds = address_feeds();
    let mut merged: HashMap<String, Vec<String>> = HashMap::new();
    for (bot_name, url) in &feeds {
        match client.get(url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(text) => {
                    let cidrs = parse_prefixes_json(&text);
                    if !cidrs.is_empty() {
                        merged.insert(bot_name.clone(), cidrs);
                    }
                }
                Err(e) => tracing::debug!(bot = %bot_name, error = %e, "failed reading AI IP feed"),
            },
            Ok(resp) => {
                tracing::debug!(bot = %bot_name, status = %resp.status(), "AI IP feed returned non-200");
            }
            Err(e) => tracing::debug!(bot = %bot_name, error = %e, "failed fetching AI IP feed"),
        }
    }

    if merged.is_empty() {
        anyhow::bail!("no AI crawler IP feeds returned valid prefixes");
    }
    let count = update_dynamic_bot_ips(merged, Utc::now().timestamp());
    Ok(count)
}

/// Load previously persisted signer key directories from disk on startup (no-op if absent).
pub fn load_cached_signer_keys(cache_path: &Path) -> Option<usize> {
    let raw = std::fs::read_to_string(cache_path).ok()?;
    let set: SignerKeySet = serde_json::from_str(&raw).ok()?;
    let total: usize = set.by_host.values().map(Vec::len).sum();
    if total == 0 {
        return None;
    }
    replace_signer_key_set(set);
    Some(total)
}

/// Fetch `/.well-known/http-message-signatures-directory` over HTTPS (no redirects, bounded size)
/// ONLY for signer hostnames declared in the active agent catalog. Keeps previous keys on failure
/// and persists the last good key set to `cache_path` across restarts.
pub async fn refresh_signer_key_directories(cache_path: Option<&Path>) -> anyhow::Result<usize> {
    let hosts = catalog_signer_hosts();
    if hosts.is_empty() {
        return Ok(0);
    }
    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("derecho/{}", env!("CARGO_PKG_VERSION")))
        .build()?;

    let now = Utc::now().timestamp();
    let mut updated_total = 0usize;
    let mut cleared_any = false;
    for host in &hosts {
        let url = format!("https://{host}/.well-known/http-message-signatures-directory");
        match client.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => {
                match read_bounded_bytes(resp, MAX_JWK_DIR_BYTES, "signer JWK directory").await {
                    Ok(bytes) => match std::str::from_utf8(&bytes)
                        .map_err(|e| e.to_string())
                        .and_then(parse_jwk_directory)
                    {
                        Ok(keys) if !keys.is_empty() => {
                            updated_total += update_host_signer_keys(host, keys, now);
                        }
                        Ok(_) => {
                            if clear_host_signer_keys(host, now) {
                                cleared_any = true;
                                tracing::info!(signer = %host, "revoked cached signer keys after empty JWK directory");
                            } else {
                                tracing::debug!(signer = %host, "signer JWK directory had no Ed25519 keys");
                            }
                        }
                        Err(e) => {
                            tracing::debug!(signer = %host, error = %e, "failed parsing signer JWK directory");
                        }
                    },
                    Err(e) => {
                        tracing::debug!(signer = %host, error = %e, "signer JWK directory exceeded safety cap");
                    }
                }
            }
            Ok(resp) => {
                tracing::debug!(signer = %host, status = %resp.status(), "signer JWK directory returned non-200");
            }
            Err(e) => {
                tracing::debug!(signer = %host, error = %e, "failed fetching signer JWK directory");
            }
        }
    }

    if (updated_total > 0 || cleared_any)
        && let Some(path) = cache_path
        && let Ok(json) = serde_json::to_vec(&current_signer_key_set())
    {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        let tmp = path.with_extension("json.tmp");
        if std::fs::write(&tmp, &json).is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }

    Ok(updated_total)
}

/// Spawn a daily background loop that refreshes the signed agent catalog feed (when enabled),
/// triggers automatic reclassification when `catalog_version` advances, refreshes Web Bot Auth
/// key directories for catalog signers, and refreshes official AI crawler IP feeds on the hub.
pub fn spawn_catalog_and_ip_refresher(
    auto_update_catalog: bool,
    catalog_url: Option<String>,
    cache_path: Option<PathBuf>,
    store: Option<std::sync::Arc<SqliteStore>>,
    retention_days: u32,
) {
    let url = catalog_url.unwrap_or_else(default_catalog_url);
    let keys_cache_path = cache_path
        .as_ref()
        .and_then(|p| p.parent().map(|dir| dir.join("signer-keys.json")));
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        loop {
            if auto_update_catalog {
                let prev_ver = catalog_version();
                match refresh_catalog_feed(&url, cache_path.as_deref()).await {
                    Ok(ver) => {
                        tracing::info!(version = %ver, "refreshed signed agent catalog");
                        if ver != prev_ver
                            && let Some(ref st) = store
                            && !st.writer().try_send_reclassify(ReclassifyOptions {
                                site_id: None,
                                dry_run: false,
                                retention_days,
                                ..Default::default()
                            })
                        {
                            tracing::warn!(
                                version = %ver,
                                "writer channel full; automatic catalog reclassification skipped (run `derecho reclassify` manually)"
                            );
                        }
                    }
                    Err(e) => {
                        tracing::debug!(error = %e, url = %url, "agent catalog refresh skipped; keeping active catalog")
                    }
                }
            }
            match refresh_signer_key_directories(keys_cache_path.as_deref()).await {
                Ok(n) if n > 0 => {
                    tracing::info!(keys = n, "refreshed Web Bot Auth signer key directories")
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::debug!(error = %e, "Web Bot Auth signer key refresh deferred")
                }
            }
            match refresh_ai_crawler_ips().await {
                Ok(n) => tracing::info!(cidrs = n, "refreshed official AI crawler IP ranges"),
                Err(e) => {
                    tracing::warn!(error = %e, "AI crawler IP refresh failed; keeping fallback ranges")
                }
            }
            tokio::time::sleep(DAILY_INTERVAL).await;
        }
    });
}

/// Spawn a daily background loop that refreshes official AI crawler IP feeds on the hub.
pub fn spawn_ai_bot_ip_refresher() {
    spawn_catalog_and_ip_refresher(false, None, None, None, 90);
}

/// Spawn a daily background loop (with startup jitter) that keeps DB-IP City & ASN `.mmdb`
/// files up to date and hot-swaps `holder` in place with zero downtime.
pub fn spawn_geoip_auto_updater(geo_path: PathBuf, asn_path: Option<PathBuf>, holder: GeoIpHolder) {
    tokio::spawn(async move {
        let jitter_secs: u64 = rand::thread_rng().gen_range(30..=90);
        tokio::time::sleep(Duration::from_secs(jitter_secs)).await;
        loop {
            match update_geoip_files(&geo_path, asn_path.as_deref(), false).await {
                Ok(Some((resolver, ym))) => {
                    holder.swap(resolver, Some(ym.clone()));
                    tracing::info!(version = %ym, "hot-reloaded updated DB-IP City & ASN databases");
                }
                Ok(None) => {
                    tracing::debug!("DB-IP GeoIP/ASN databases already up to date");
                }
                Err(e) => {
                    tracing::warn!(error = %e, "automatic DB-IP GeoIP/ASN update failed; keeping current databases");
                }
            }
            tokio::time::sleep(DAILY_INTERVAL).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_openai_and_perplexity_prefix_json() {
        let raw = r#"{
            "creationTime": "2026-12-05T00:00:00Z",
            "prefixes": [
                {"ipv4Prefix": "20.171.206.0/24"},
                {"ipv6Prefix": "2607:6bc0::/48"}
            ]
        }"#;
        assert_eq!(
            parse_prefixes_json(raw),
            vec!["20.171.206.0/24".to_string(), "2607:6bc0::/48".to_string()]
        );
    }
}
