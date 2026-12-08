use crate::wire::TrafficKind;
use ipnet::IpNet;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{LazyLock, RwLock};

const BUILTIN_CATALOG_JSON: &str = include_str!("../data/agent_catalog.json");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AgentRole {
    /// Interactive assistant fetching a page live on behalf of a person.
    Assistant,
    /// Builds a live answer / search index.
    Search,
    /// Training or bulk collection crawler.
    #[default]
    Crawler,
    /// Uptime / health monitor.
    Monitor,
    /// Generic bot, HTTP client, social previewer, scanner, etc.
    Other,
}

impl AgentRole {
    pub fn is_assistant(self) -> bool {
        matches!(self, Self::Assistant)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Assistant => "assistant",
            Self::Search => "search",
            Self::Crawler => "crawler",
            Self::Monitor => "monitor",
            Self::Other => "other",
        }
    }

    pub fn display_label(self) -> &'static str {
        match self {
            Self::Assistant => "Assistant",
            Self::Search => "Search",
            Self::Crawler => "Crawler",
            Self::Monitor => "Monitor",
            Self::Other => "Other",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum AddressPolicy {
    /// An address outside the published range means impersonation.
    Strict,
    /// An address outside the published range means "cannot verify".
    #[default]
    Advisory,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentEntry {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub operator: String,
    pub role: AgentRole,
    #[serde(default)]
    pub ua_tokens: Vec<String>,
    #[serde(default)]
    pub signers: Vec<String>,
    #[serde(default)]
    pub address_feed: Option<String>,
    #[serde(default)]
    pub fallback_cidrs: Vec<String>,
    #[serde(default)]
    pub address_policy: AddressPolicy,
    /// Whether this agent counts as an AI agent (`TrafficKind::AiCrawler`) vs generic bot (`TrafficKind::Bot`).
    /// Defaults to `true` for `Assistant | Search | Crawler` and `false` for `Monitor | Other`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai: Option<bool>,
}

impl AgentEntry {
    pub fn is_ai(&self) -> bool {
        self.ai.unwrap_or(matches!(
            self.role,
            AgentRole::Assistant | AgentRole::Search | AgentRole::Crawler
        ))
    }

    pub fn traffic_kind(&self) -> TrafficKind {
        if self.is_ai() {
            TrafficKind::AiCrawler
        } else {
            TrafficKind::Bot
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.id.trim().is_empty() {
            return Err("agent entry id must not be empty".to_string());
        }
        if self.name.trim().is_empty() {
            return Err(format!("agent '{}' name must not be empty", self.id));
        }
        if self.ua_tokens.is_empty() && self.signers.is_empty() {
            return Err(format!(
                "agent '{}' must declare at least one ua_token or signer",
                self.id
            ));
        }
        for tok in &self.ua_tokens {
            if tok.trim().is_empty() {
                return Err(format!("agent '{}' has an empty ua_token", self.id));
            }
        }
        for signer in &self.signers {
            if normalize_signer_host(signer).is_none() {
                return Err(format!(
                    "agent '{}' has invalid signer '{}'",
                    self.id, signer
                ));
            }
        }
        if let Some(ref feed_url) = self.address_feed {
            let parsed = url::Url::parse(feed_url).map_err(|e| {
                format!(
                    "agent '{}' has invalid address_feed '{feed_url}': {e}",
                    self.id
                )
            })?;
            if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                return Err(format!(
                    "agent '{}' address_feed '{feed_url}' must be a valid http:// or https:// URL",
                    self.id
                ));
            }
        }
        for cidr in &self.fallback_cidrs {
            if cidr.trim().parse::<IpNet>().is_err() {
                return Err(format!("agent '{}' has invalid CIDR '{}'", self.id, cidr));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentCatalog {
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_ts: Option<i64>,
    pub agents: Vec<AgentEntry>,
}

impl AgentCatalog {
    pub fn validate(&self) -> Result<(), String> {
        if self.version.trim().is_empty() {
            return Err("agent catalog version must not be empty".to_string());
        }
        if self.agents.is_empty() {
            return Err("agent catalog must contain at least one agent".to_string());
        }
        for entry in &self.agents {
            entry.validate()?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct UaMatcher {
    needle: String,
    id: String,
    name: String,
    kind: TrafficKind,
    role: AgentRole,
    address_policy: AddressPolicy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentMatch {
    pub id: String,
    pub name: String,
    pub kind: TrafficKind,
    pub role: AgentRole,
    pub address_policy: AddressPolicy,
}

#[derive(Debug, Clone)]
struct CompiledAgent {
    entry: AgentEntry,
    fallback_nets: Vec<IpNet>,
}

#[derive(Debug, Clone)]
struct CompiledCatalog {
    effective: AgentCatalog,
    ai_matchers: Vec<UaMatcher>,
    bot_matchers: Vec<UaMatcher>,
    by_name_lower: HashMap<String, usize>,
    by_id_lower: HashMap<String, usize>,
    by_signer_host: HashMap<String, usize>,
    agents: Vec<CompiledAgent>,
}

impl CompiledCatalog {
    fn build(base: &AgentCatalog, overrides: &[AgentEntry]) -> Self {
        let mut merged_entries: Vec<AgentEntry> =
            Vec::with_capacity(base.agents.len() + overrides.len());

        // Custom overrides take precedence: if an override matches an existing id or name,
        // it replaces that entry in place; otherwise it is prepended ahead of the base catalog.
        let mut consumed_overrides = vec![false; overrides.len()];

        // First collect net-new overrides (not matching any base entry).
        let base_ids: HashMap<String, usize> = base
            .agents
            .iter()
            .enumerate()
            .map(|(i, a)| (a.id.to_ascii_lowercase(), i))
            .collect();
        let base_names: HashMap<String, usize> = base
            .agents
            .iter()
            .enumerate()
            .map(|(i, a)| (a.name.to_ascii_lowercase(), i))
            .collect();

        let mut base_replacements: HashMap<usize, AgentEntry> = HashMap::new();
        for (idx, ov) in overrides.iter().enumerate() {
            if let Some(&b_idx) = base_ids
                .get(&ov.id.to_ascii_lowercase())
                .or_else(|| base_names.get(&ov.name.to_ascii_lowercase()))
            {
                base_replacements.insert(b_idx, ov.clone());
                consumed_overrides[idx] = true;
            }
        }

        for (idx, ov) in overrides.iter().enumerate() {
            if !consumed_overrides[idx] {
                merged_entries.push(ov.clone());
            }
        }
        for (b_idx, entry) in base.agents.iter().enumerate() {
            if let Some(repl) = base_replacements.get(&b_idx) {
                merged_entries.push(repl.clone());
            } else {
                merged_entries.push(entry.clone());
            }
        }

        let effective_version = if overrides.is_empty() {
            base.version.clone()
        } else {
            let hash_hex = short_override_hash(overrides);
            format!("{}+cfg-{hash_hex}", base.version)
        };

        let mut ai_matchers = Vec::new();
        let mut bot_matchers = Vec::new();
        let mut by_name_lower = HashMap::new();
        let mut by_id_lower = HashMap::new();
        let mut by_signer_host = HashMap::new();
        let mut compiled_agents = Vec::with_capacity(merged_entries.len());

        for (idx, entry) in merged_entries.iter().enumerate() {
            let kind = entry.traffic_kind();
            let target_matchers = if entry.is_ai() {
                &mut ai_matchers
            } else {
                &mut bot_matchers
            };
            for tok in &entry.ua_tokens {
                target_matchers.push(UaMatcher {
                    needle: tok.to_ascii_lowercase(),
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    kind,
                    role: entry.role,
                    address_policy: entry.address_policy,
                });
            }

            by_name_lower.insert(entry.name.to_ascii_lowercase(), idx);
            by_id_lower.insert(entry.id.to_ascii_lowercase(), idx);

            for signer in &entry.signers {
                if let Some(host) = normalize_signer_host(signer) {
                    by_signer_host.entry(host).or_insert(idx);
                }
            }

            let fallback_nets = entry
                .fallback_cidrs
                .iter()
                .filter_map(|c| c.trim().parse::<IpNet>().ok())
                .collect();

            compiled_agents.push(CompiledAgent {
                entry: entry.clone(),
                fallback_nets,
            });
        }

        // Stable-sort by descending token length so more-specific tokens (e.g. "claude-searchbot"
        // or "gptbot-research") always win over shorter prefixes while preserving override order on ties.
        ai_matchers.sort_by_key(|a| std::cmp::Reverse(a.needle.len()));
        bot_matchers.sort_by_key(|a| std::cmp::Reverse(a.needle.len()));

        Self {
            effective: AgentCatalog {
                version: effective_version,
                updated_ts: base.updated_ts,
                agents: merged_entries,
            },
            ai_matchers,
            bot_matchers,
            by_name_lower,
            by_id_lower,
            by_signer_host,
            agents: compiled_agents,
        }
    }
}

fn short_override_hash(overrides: &[AgentEntry]) -> String {
    let serialized = serde_json::to_vec(overrides).unwrap_or_default();
    let digest = Sha256::digest(&serialized);
    hex::encode(&digest[..4])
}

/// Extract a lowercase hostname from a `Signature-Agent` URL (e.g. `https://chatgpt.com` -> `chatgpt.com`)
/// or accept a bare lowercase hostname.
pub fn normalize_signer_host(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let host = if trimmed.contains("://") {
        url::Url::parse(trimmed)
            .ok()?
            .host_str()?
            .to_ascii_lowercase()
    } else {
        trimmed.trim_end_matches('/').to_ascii_lowercase()
    };
    if host.is_empty() || host.len() > 64 {
        return None;
    }
    if host
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
    {
        Some(host)
    } else {
        None
    }
}

struct CatalogState {
    base: AgentCatalog,
    overrides: Vec<AgentEntry>,
    compiled: CompiledCatalog,
}

/// Parse the compiled-in floor catalog (`data/agent_catalog.json`).
pub fn builtin_catalog() -> AgentCatalog {
    serde_json::from_str(BUILTIN_CATALOG_JSON)
        .expect("compiled-in data/agent_catalog.json must be valid JSON")
}

static ACTIVE_CATALOG: LazyLock<RwLock<CatalogState>> = LazyLock::new(|| {
    let base = builtin_catalog();
    let compiled = CompiledCatalog::build(&base, &[]);
    RwLock::new(CatalogState {
        base,
        overrides: Vec::new(),
        compiled,
    })
});

/// Replace the active base catalog (from a verified signed feed or hub sync).
/// Preserves any site-owner config overrides layered on top.
pub fn replace_feed_catalog(catalog: AgentCatalog) -> Result<String, String> {
    catalog.validate()?;
    let mut guard = ACTIVE_CATALOG
        .write()
        .map_err(|_| "agent catalog lock poisoned".to_string())?;
    let compiled = CompiledCatalog::build(&catalog, &guard.overrides);
    let version = compiled.effective.version.clone();
    guard.base = catalog;
    guard.compiled = compiled;
    Ok(version)
}

/// Set site-owner custom agent entries layered on top of the active feed/floor catalog.
pub fn set_config_agents(entries: Vec<AgentEntry>) -> Result<String, String> {
    for entry in &entries {
        entry.validate()?;
    }
    let mut guard = ACTIVE_CATALOG
        .write()
        .map_err(|_| "agent catalog lock poisoned".to_string())?;
    let compiled = CompiledCatalog::build(&guard.base, &entries);
    let version = compiled.effective.version.clone();
    guard.overrides = entries;
    guard.compiled = compiled;
    Ok(version)
}

/// Reset the active catalog to the compiled-in floor with no overrides (primarily for tests).
pub fn reset_to_builtin() {
    if let Ok(mut guard) = ACTIVE_CATALOG.write() {
        let base = builtin_catalog();
        let compiled = CompiledCatalog::build(&base, &[]);
        guard.base = base;
        guard.overrides.clear();
        guard.compiled = compiled;
    }
}

/// Return a snapshot of the effective merged catalog (for `GET /ingest/v1/catalog`).
pub fn current_catalog() -> AgentCatalog {
    match ACTIVE_CATALOG.read() {
        Ok(g) => g.compiled.effective.clone(),
        Err(_) => builtin_catalog(),
    }
}

/// Compare two catalog versions (ignoring any `+cfg-...` local override suffix).
/// Returns `true` if `candidate` is strictly newer than `current` (e.g. `2026-12-08.10 > 2026-12-08.2`).
pub fn version_is_newer(candidate: &str, current: &str) -> bool {
    fn parse_parts(v: &str) -> Vec<Result<u64, &str>> {
        let base = v.split('+').next().unwrap_or(v).trim();
        base.split(['-', '.'])
            .map(|seg| seg.parse::<u64>().map_err(|_| seg))
            .collect()
    }
    let a = parse_parts(candidate);
    let b = parse_parts(current);
    for (pa, pb) in a.iter().zip(b.iter()) {
        let ord = match (pa, pb) {
            (Ok(na), Ok(nb)) => na.cmp(nb),
            (Err(sa), Err(sb)) => sa.cmp(sb),
            (Ok(_), Err(_)) => std::cmp::Ordering::Greater,
            (Err(_), Ok(_)) => std::cmp::Ordering::Less,
        };
        if ord != std::cmp::Ordering::Equal {
            return ord == std::cmp::Ordering::Greater;
        }
    }
    a.len() > b.len()
}

/// Return the effective `catalog_version` string.
pub fn catalog_version() -> String {
    match ACTIVE_CATALOG.read() {
        Ok(g) => g.compiled.effective.version.clone(),
        Err(_) => builtin_catalog().version,
    }
}

/// Return `(catalog_version, agent_count, updated_ts)` for diagnostics (`doctor`/`status`).
pub fn catalog_stats() -> (String, usize, Option<i64>) {
    match ACTIVE_CATALOG.read() {
        Ok(g) => (
            g.compiled.effective.version.clone(),
            g.compiled.effective.agents.len(),
            g.compiled.effective.updated_ts,
        ),
        Err(_) => {
            let b = builtin_catalog();
            (b.version, b.agents.len(), b.updated_ts)
        }
    }
}

/// Match a lowercased User-Agent string against the active catalog.
/// AI agents are checked before generic bots so more-specific AI tokens always win.
pub fn classify_ua(ua_lower: &str) -> Option<(TrafficKind, String, AgentRole)> {
    classify_ua_match(ua_lower).map(|m| (m.kind, m.name, m.role))
}

/// Match a lowercased User-Agent string against the active catalog, returning full metadata.
pub fn classify_ua_match(ua_lower: &str) -> Option<AgentMatch> {
    let guard = ACTIVE_CATALOG.read().ok()?;
    for m in &guard.compiled.ai_matchers {
        if ua_lower.contains(&m.needle) {
            return Some(AgentMatch {
                id: m.id.clone(),
                name: m.name.clone(),
                kind: m.kind,
                role: m.role,
                address_policy: m.address_policy,
            });
        }
    }
    for m in &guard.compiled.bot_matchers {
        if ua_lower.contains(&m.needle) {
            return Some(AgentMatch {
                id: m.id.clone(),
                name: m.name.clone(),
                kind: m.kind,
                role: m.role,
                address_policy: m.address_policy,
            });
        }
    }
    None
}

/// Match extracted `ua_products` tokens (names only) against the active catalog.
/// Used by hub authority at ingest and by reclassification.
pub fn classify_ua_products(products: &[String]) -> Option<AgentMatch> {
    if products.is_empty() {
        return None;
    }
    let lowered: Vec<String> = products.iter().map(|p| p.to_ascii_lowercase()).collect();
    let guard = ACTIVE_CATALOG.read().ok()?;
    for m in &guard.compiled.ai_matchers {
        let exact_only = m.needle.ends_with('/');
        let needle = m.needle.trim_end_matches('/');
        let matched = if exact_only {
            lowered.iter().any(|p| p == needle)
        } else {
            lowered.iter().any(|p| p == needle || p.contains(needle))
        };
        if matched {
            return Some(AgentMatch {
                id: m.id.clone(),
                name: m.name.clone(),
                kind: m.kind,
                role: m.role,
                address_policy: m.address_policy,
            });
        }
    }
    for m in &guard.compiled.bot_matchers {
        let exact_only = m.needle.ends_with('/');
        let needle = m.needle.trim_end_matches('/');
        let matched = if exact_only {
            lowered.iter().any(|p| p == needle)
        } else {
            lowered.iter().any(|p| p == needle || p.contains(needle))
        };
        if matched {
            return Some(AgentMatch {
                id: m.id.clone(),
                name: m.name.clone(),
                kind: m.kind,
                role: m.role,
                address_policy: m.address_policy,
            });
        }
    }
    None
}

/// Look up an agent's role by canonical name or id (case-insensitive).
/// Defaults to `AgentRole::Crawler` for unknown AI agent names so legacy reports remain safe.
pub fn role_for_agent(name_or_id: &str) -> AgentRole {
    let key = name_or_id.to_ascii_lowercase();
    if let Ok(guard) = ACTIVE_CATALOG.read()
        && let Some(&idx) = guard
            .compiled
            .by_name_lower
            .get(&key)
            .or_else(|| guard.compiled.by_id_lower.get(&key))
    {
        return guard.compiled.agents[idx].entry.role;
    }
    AgentRole::Crawler
}

/// Look up a full `AgentEntry` by canonical name or id (case-insensitive).
pub fn lookup_agent(name_or_id: &str) -> Option<AgentEntry> {
    let key = name_or_id.to_ascii_lowercase();
    let guard = ACTIVE_CATALOG.read().ok()?;
    let &idx = guard
        .compiled
        .by_name_lower
        .get(&key)
        .or_else(|| guard.compiled.by_id_lower.get(&key))?;
    Some(guard.compiled.agents[idx].entry.clone())
}

/// Look up an `AgentEntry` by `Signature-Agent` URL or hostname.
pub fn lookup_by_signer(signer: &str) -> Option<AgentEntry> {
    let host = normalize_signer_host(signer)?;
    let guard = ACTIVE_CATALOG.read().ok()?;
    let &idx = guard.compiled.by_signer_host.get(&host)?;
    Some(guard.compiled.agents[idx].entry.clone())
}

/// Return all `(agent_name, feed_url)` pairs declared in the active catalog.
pub fn address_feeds() -> Vec<(String, String)> {
    let Ok(guard) = ACTIVE_CATALOG.read() else {
        return Vec::new();
    };
    guard
        .compiled
        .agents
        .iter()
        .filter_map(|a| {
            a.entry
                .address_feed
                .as_ref()
                .map(|url| (a.entry.name.clone(), url.clone()))
        })
        .collect()
}

/// Return all unique lowercase `Signature-Agent` hostnames declared in the active catalog.
/// Only these hosts are ever contacted for `/.well-known/http-message-signatures-directory`.
pub fn catalog_signer_hosts() -> Vec<String> {
    let Ok(guard) = ACTIVE_CATALOG.read() else {
        return Vec::new();
    };
    let mut hosts: Vec<String> = guard.compiled.by_signer_host.keys().cloned().collect();
    hosts.sort();
    hosts
}

/// Return the configured `AddressPolicy` (`Strict` vs `Advisory`) for `bot_name`.
pub fn address_policy(bot_name: &str) -> AddressPolicy {
    let key = bot_name.to_ascii_lowercase();
    if let Ok(guard) = ACTIVE_CATALOG.read()
        && let Some(&idx) = guard
            .compiled
            .by_name_lower
            .get(&key)
            .or_else(|| guard.compiled.by_id_lower.get(&key))
    {
        return guard.compiled.agents[idx].entry.address_policy;
    }
    AddressPolicy::Advisory
}

/// Check `ip` against the active catalog's compiled-in/fallback CIDRs for `bot_name`.
/// Returns `Some(true)` if in range, `Some(false)` if outside a `Strict` range,
/// or `None` if no range is declared or the agent uses `Advisory` policy and the IP is outside.
pub fn fallback_ip_check(bot_name: &str, ip: IpAddr) -> Option<bool> {
    let key = bot_name.to_ascii_lowercase();
    let guard = ACTIVE_CATALOG.read().ok()?;
    let &idx = guard
        .compiled
        .by_name_lower
        .get(&key)
        .or_else(|| guard.compiled.by_id_lower.get(&key))?;
    let agent = &guard.compiled.agents[idx];
    if agent.fallback_nets.is_empty() {
        return None;
    }
    if agent.fallback_nets.iter().any(|net| net.contains(&ip)) {
        return Some(true);
    }
    match agent.entry.address_policy {
        AddressPolicy::Strict => Some(false),
        AddressPolicy::Advisory => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_validates_and_has_expected_seed_roles() {
        let cat = builtin_catalog();
        assert!(cat.validate().is_ok());
        assert!(cat.agents.len() >= 80);

        let compiled = CompiledCatalog::build(&cat, &[]);
        let role_of = |name: &str| {
            let idx = compiled.by_name_lower[&name.to_ascii_lowercase()];
            compiled.agents[idx].entry.role
        };

        // Seed data role changes
        assert_eq!(role_of("OAI-SearchBot"), AgentRole::Search);
        assert_eq!(role_of("Meta-ExternalFetcher"), AgentRole::Assistant);
        // Role labels
        assert_eq!(role_of("Claude-SearchBot"), AgentRole::Search);
        assert_eq!(role_of("PerplexityBot"), AgentRole::Search);
        // New declared assistants
        assert_eq!(role_of("Google-Agent"), AgentRole::Assistant);
        assert_eq!(role_of("Claude-Agent"), AgentRole::Assistant);
        // Existing assistants
        assert_eq!(role_of("ChatGPT-User"), AgentRole::Assistant);
        assert_eq!(role_of("Claude-User"), AgentRole::Assistant);
        assert_eq!(role_of("Perplexity-User"), AgentRole::Assistant);
        assert_eq!(role_of("DuckAssistBot"), AgentRole::Assistant);
        assert_eq!(role_of("MistralAI-User"), AgentRole::Assistant);
    }

    #[test]
    fn custom_override_layers_and_bumps_version() {
        let base = builtin_catalog();
        let custom = vec![AgentEntry {
            id: "acme-assistant".to_string(),
            name: "Acme-Assistant".to_string(),
            operator: "Acme".to_string(),
            role: AgentRole::Assistant,
            ua_tokens: vec!["acme-assistant".to_string()],
            signers: vec!["https://acme.example".to_string()],
            address_feed: None,
            fallback_cidrs: vec![],
            address_policy: AddressPolicy::Advisory,
            ai: None,
        }];
        let compiled = CompiledCatalog::build(&base, &custom);
        assert!(compiled.effective.version.starts_with(&base.version));
        assert!(compiled.effective.version.contains("+cfg-"));
        assert!(compiled.by_name_lower.contains_key("acme-assistant"));
        assert!(compiled.by_signer_host.contains_key("acme.example"));
    }

    #[test]
    fn normalize_signer_host_handles_urls_and_bare_hosts() {
        assert_eq!(
            normalize_signer_host("https://ChatGPT.com/path"),
            Some("chatgpt.com".to_string())
        );
        assert_eq!(
            normalize_signer_host("chatgpt.com"),
            Some("chatgpt.com".to_string())
        );
        assert_eq!(normalize_signer_host("not a host!"), None);
    }
}
