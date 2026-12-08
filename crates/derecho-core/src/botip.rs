use crate::agents::{AddressPolicy, address_policy, fallback_ip_check};
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, RwLock};

/// Dynamic, hot-swappable AI crawler IP ranges fetched from official provider JSON feeds.
#[derive(Debug, Default)]
struct DynamicBotIps {
    /// Map of canonical provider/bot key (e.g. `"GPTBot"`, `"PerplexityBot"`) -> parsed CIDRs.
    by_bot: HashMap<String, Vec<IpNet>>,
    /// Raw CIDR strings exported to remote agents via `GET /ingest/v1/bot-ips`.
    raw_by_bot: HashMap<String, Vec<String>>,
    updated_ts: Option<i64>,
}

static DYNAMIC_BOT_IPS: LazyLock<RwLock<DynamicBotIps>> =
    LazyLock::new(|| RwLock::new(DynamicBotIps::default()));

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BotIpFeedPayload {
    pub updated_ts: Option<i64>,
    pub ranges: HashMap<String, Vec<String>>,
}

/// Replace the dynamic AI crawler IP table in memory (merged with compiled-in fallbacks on lookup).
pub fn update_dynamic_bot_ips(ranges: HashMap<String, Vec<String>>, updated_ts: i64) -> usize {
    let mut parsed: HashMap<String, Vec<IpNet>> = HashMap::new();
    let mut clean_raw: HashMap<String, Vec<String>> = HashMap::new();
    let mut total_cidrs = 0usize;
    for (bot, cidrs) in ranges {
        let mut nets = Vec::new();
        let mut valid_strs = Vec::new();
        for c in cidrs {
            if let Ok(net) = c.trim().parse::<IpNet>() {
                nets.push(net);
                valid_strs.push(net.to_string());
            }
        }
        if !nets.is_empty() {
            total_cidrs += nets.len();
            parsed.insert(bot.clone(), nets);
            clean_raw.insert(bot, valid_strs);
        }
    }
    if let Ok(mut guard) = DYNAMIC_BOT_IPS.write() {
        guard.by_bot = parsed;
        guard.raw_by_bot = clean_raw;
        guard.updated_ts = Some(updated_ts);
    }
    total_cidrs
}

/// Export current dynamic bot IP ranges for remote agents (`GET /ingest/v1/bot-ips`).
pub fn export_dynamic_bot_ips() -> BotIpFeedPayload {
    match DYNAMIC_BOT_IPS.read() {
        Ok(g) => BotIpFeedPayload {
            updated_ts: g.updated_ts,
            ranges: g.raw_by_bot.clone(),
        },
        Err(_) => BotIpFeedPayload {
            updated_ts: None,
            ranges: HashMap::new(),
        },
    }
}

/// Return `(feed_count, total_cidrs, updated_ts)` for Fleet Health diagnostics.
pub fn dynamic_bot_ip_stats() -> (usize, usize, Option<i64>) {
    match DYNAMIC_BOT_IPS.read() {
        Ok(g) => {
            let feeds = g.by_bot.len();
            let cidrs: usize = g.by_bot.values().map(Vec::len).sum();
            (feeds, cidrs, g.updated_ts)
        }
        Err(_) => (0, 0, None),
    }
}

/// Verify whether `ip_str` belongs to the published official IP range for `bot_name`.
/// Checks dynamically-synced official feeds first, falling back to the active agent catalog's
/// fallback ranges and respecting each agent's `AddressPolicy` (`Strict` vs `Advisory`).
pub fn verify_ai_crawler_ip(bot_name: &str, ip_str: &str) -> Option<bool> {
    let ip: IpAddr = ip_str.trim().parse::<IpAddr>().ok()?.to_canonical();
    if let Ok(guard) = DYNAMIC_BOT_IPS.read()
        && let Some(nets) = guard.by_bot.get(bot_name)
        && !nets.is_empty()
    {
        if nets.iter().any(|net| net.contains(&ip)) {
            return Some(true);
        }
        // Also check catalog fallback before returning false/None in case of feed lag.
        if fallback_ip_check(bot_name, ip) == Some(true) {
            return Some(true);
        }
        return match address_policy(bot_name) {
            AddressPolicy::Strict => Some(false),
            AddressPolicy::Advisory => None,
        };
    }
    fallback_ip_check(bot_name, ip)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verifies_official_and_flags_spoofed_ai_crawler_ips() {
        assert_eq!(
            verify_ai_crawler_ip("ClaudeBot", "160.79.104.12"),
            Some(true)
        );
        assert_eq!(verify_ai_crawler_ip("ClaudeBot", "203.0.113.5"), None);
        assert_eq!(verify_ai_crawler_ip("GPTBot", "20.171.206.42"), Some(true));
        assert_eq!(verify_ai_crawler_ip("GPTBot", "198.51.100.7"), Some(false));
        assert_eq!(verify_ai_crawler_ip("CCBot", "198.51.100.7"), None);
    }
}
