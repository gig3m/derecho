use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, RwLock};

/// Published official IP CIDR prefixes for major AI crawlers.
/// Used to flag whether a request claiming to be `GPTBot`, `OAI-SearchBot`, `ChatGPT-User`,
/// `ClaudeBot`, or `PerplexityBot` actually originated from the provider's published ranges.
struct BotRangeSet {
    prefixes: Vec<IpNet>,
}

impl BotRangeSet {
    fn from_cidrs(cidrs: &[&str]) -> Self {
        let prefixes = cidrs
            .iter()
            .filter_map(|s| s.parse::<IpNet>().ok())
            .collect();
        Self { prefixes }
    }

    fn contains(&self, ip: IpAddr) -> bool {
        self.prefixes.iter().any(|net| net.contains(&ip))
    }
}

// Published OpenAI crawler ranges (https://openai.com/gptbot.json, searchbot.json, chatgpt-user.json)
static OPENAI_RANGES: LazyLock<BotRangeSet> = LazyLock::new(|| {
    BotRangeSet::from_cidrs(&[
        "20.15.240.64/28",
        "20.15.240.80/28",
        "20.15.240.96/28",
        "20.15.240.176/28",
        "20.15.241.0/28",
        "20.15.242.128/28",
        "20.15.242.144/28",
        "20.15.242.192/28",
        "40.83.2.64/28",
        "52.230.152.0/28",
        "23.98.142.176/28",
        "40.84.180.224/28",
        "13.65.240.240/28",
        "20.171.206.0/24",
        "20.171.207.0/24",
        "4.227.36.0/25",
        "172.182.202.0/25",
        "172.182.204.0/24",
        "172.182.207.0/25",
        "74.7.227.0/25",
        "74.7.228.0/25",
        "74.7.230.0/25",
        "20.42.10.176/28",
        "172.203.190.128/28",
        "51.8.102.0/24",
    ])
});

// Published Anthropic IP ranges (https://docs.anthropic.com/en/api/ip-addresses).
// Note: ClaudeBot also crawls from cloud provider space, so non-matching IPs return `None`
// (unverifiable) rather than `Some(false)` (spoofed).
static ANTHROPIC_RANGES: LazyLock<BotRangeSet> =
    LazyLock::new(|| BotRangeSet::from_cidrs(&["160.79.104.0/21", "2607:6bc0::/48"]));

// Published Perplexity crawler ranges (https://www.perplexity.ai/perplexitybot.json)
static PERPLEXITY_RANGES: LazyLock<BotRangeSet> = LazyLock::new(|| {
    BotRangeSet::from_cidrs(&[
        "107.20.236.150/32",
        "3.224.62.45/32",
        "18.210.92.235/32",
        "3.222.232.239/32",
        "3.211.124.183/32",
        "3.231.139.107/32",
        "18.97.1.224/28",
        "18.97.9.96/29",
        "44.208.221.197/32",
    ])
});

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
/// Checks dynamically-synced official feeds first, falling back to compiled-in ranges.
pub fn verify_ai_crawler_ip(bot_name: &str, ip_str: &str) -> Option<bool> {
    let ip: IpAddr = ip_str.trim().parse::<IpAddr>().ok()?.to_canonical();
    if let Ok(guard) = DYNAMIC_BOT_IPS.read()
        && let Some(nets) = guard.by_bot.get(bot_name)
        && !nets.is_empty()
    {
        if nets.iter().any(|net| net.contains(&ip)) {
            return Some(true);
        }
        // Also check compiled-in fallback before returning false in case of feed lag.
        if static_contains(bot_name, ip).unwrap_or(false) {
            return Some(true);
        }
        return Some(false);
    }
    static_contains(bot_name, ip)
}

fn static_contains(bot_name: &str, ip: IpAddr) -> Option<bool> {
    match bot_name {
        "GPTBot" | "OAI-SearchBot" | "ChatGPT-User" => Some(OPENAI_RANGES.contains(ip)),
        "ClaudeBot" | "Claude-User" | "Claude-SearchBot" | "Claude-Web" | "anthropic-ai" => {
            ANTHROPIC_RANGES.contains(ip).then_some(true)
        }
        "PerplexityBot" | "Perplexity-User" => Some(PERPLEXITY_RANGES.contains(ip)),
        _ => None,
    }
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
