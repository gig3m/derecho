use serde::{Deserialize, Deserializer, Serialize, Serializer};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    Server,
    Js,
    Hybrid,
    Pixel,
}

impl EventSource {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Js => "js",
            Self::Hybrid => "hybrid",
            Self::Pixel => "pixel",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrafficKind {
    Human,
    AiCrawler,
    Bot,
}

impl TrafficKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Human => "human",
            Self::AiCrawler => "ai_crawler",
            Self::Bot => "bot",
        }
    }
}

mod hex16 {
    use super::*;

    pub fn serialize<S>(bytes: &[u8; 16], serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&hex::encode(bytes))
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<[u8; 16], D::Error>
    where
        D: Deserializer<'de>,
    {
        let s = String::deserialize(deserializer)?;
        let decoded = hex::decode(&s).map_err(serde::de::Error::custom)?;
        let arr: [u8; 16] = decoded
            .try_into()
            .map_err(|_| serde::de::Error::custom("expected 16-byte hex visitor_hash"))?;
        Ok(arr)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IngestEvent {
    pub site_id: String,
    pub ts: i64,
    #[serde(with = "hex16")]
    pub visitor_hash: [u8; 16],
    pub path: String,
    #[serde(default = "default_status")]
    pub status: u16,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referrer_host: Option<String>,
    pub traffic_kind: TrafficKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot_verified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_referral: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub city: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub os: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utm_source: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utm_medium: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub utm_campaign: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asn: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewport: Option<String>,
    pub source: EventSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event_name: Option<String>,
}

fn default_status() -> u16 {
    200
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchPayload {
    pub agent_id: String,
    pub version: String,
    pub spool_depth: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch_id: Option<u64>,
    pub events: Vec<IngestEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BatchAck {
    pub accepted: usize,
    pub dropped: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SaltResponse {
    pub site_id: String,
    pub day: i32,
    pub salt_hex: String,
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_day: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_salt_hex: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSiteSyncItem {
    pub id: String,
    #[serde(default)]
    pub domains: Vec<String>,
    #[serde(default)]
    pub ignore_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSitesPayload {
    pub sites: Vec<AgentSiteSyncItem>,
}

/// Returns true for event-driven serverless/edge bridges (Cloudflare Workers/Pages,
/// Vercel Edge Middleware, Netlify Edge Functions) that only execute on incoming requests
/// rather than sending periodic daemon heartbeats.
pub fn is_edge_agent(agent_id: &str, version: &str) -> bool {
    agent_id.starts_with("cf-worker:")
        || agent_id.starts_with("vercel-edge:")
        || agent_id.starts_with("netlify-edge:")
        || agent_id.starts_with("edge:")
        || version.starts_with("cf-worker-")
        || version.starts_with("vercel-edge-")
        || version.starts_with("netlify-edge-")
        || version.starts_with("edge-")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ingest_event_roundtrips_json() {
        let ev = IngestEvent {
            site_id: "default".into(),
            ts: 1_733_300_000,
            visitor_hash: [0xAB; 16],
            path: "/pricing".into(),
            status: 200,
            bytes: 4096,
            referrer_host: Some("chatgpt.com".into()),
            traffic_kind: TrafficKind::Human,
            bot_name: None,
            bot_verified: None,
            ai_referral: Some("ChatGPT".into()),
            country: Some("US".into()),
            region: Some("TX".into()),
            city: Some("Tyler".into()),
            browser: Some("Chrome".into()),
            os: Some("macOS".into()),
            device: Some("desktop".into()),
            utm_source: Some("newsletter".into()),
            utm_medium: Some("email".into()),
            utm_campaign: Some("launch".into()),
            asn: None,
            viewport: Some("1440x900".into()),
            source: EventSource::Hybrid,
            event_name: None,
        };
        let json = serde_json::to_string(&ev).unwrap();
        let back: IngestEvent = serde_json::from_str(&json).unwrap();
        assert_eq!(ev, back);
    }
}
