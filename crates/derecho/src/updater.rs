use chrono::{Datelike, NaiveDate, Utc};
use derecho_core::botip::update_dynamic_bot_ips;
use derecho_core::geo::{GeoIpHolder, GeoIpResolver};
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
const DAILY_INTERVAL: Duration = Duration::from_secs(86_400);

const AI_CRAWLER_FEEDS: &[(&str, &str)] = &[
    ("GPTBot", "https://openai.com/gptbot.json"),
    ("OAI-SearchBot", "https://openai.com/searchbot.json"),
    ("ChatGPT-User", "https://openai.com/chatgpt-user.json"),
    (
        "PerplexityBot",
        "https://www.perplexity.ai/perplexitybot.json",
    ),
    (
        "Perplexity-User",
        "https://www.perplexity.ai/perplexity-user.json",
    ),
];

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

/// Fetch official AI crawler IP JSON feeds and update the in-memory `DYNAMIC_BOT_IPS` table.
/// Returns the total number of valid CIDR prefixes loaded across all feeds.
pub async fn refresh_ai_crawler_ips() -> anyhow::Result<usize> {
    let client = Client::builder()
        .timeout(Duration::from_secs(10))
        .user_agent(format!("derecho/{}", env!("CARGO_PKG_VERSION")))
        .build()?;

    let mut merged: HashMap<String, Vec<String>> = HashMap::new();
    for (bot_name, url) in AI_CRAWLER_FEEDS {
        match client.get(*url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.text().await {
                Ok(text) => {
                    let cidrs = parse_prefixes_json(&text);
                    if !cidrs.is_empty() {
                        merged.insert((*bot_name).to_string(), cidrs);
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

/// Spawn a daily background loop that refreshes official AI crawler IP feeds on the hub.
pub fn spawn_ai_bot_ip_refresher() {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(10)).await;
        loop {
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
