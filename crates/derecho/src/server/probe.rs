use crate::server::AppState;
use crate::server::ui::authorize_dashboard;
use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use derecho_core::catalog::RuntimeCatalog;
use reqwest::Client;
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::Duration;

const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_INTERVAL: Duration = Duration::from_secs(86_400); // 1/site/day
const MAX_HTML_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct ScriptProbeResult {
    pub domain: String,
    pub installed: bool,
    pub matched_site: bool,
    pub checked_ts: i64,
    pub error: Option<String>,
}

pub type ScriptProbeStore = Arc<RwLock<HashMap<String, ScriptProbeResult>>>;

pub fn new_probe_store() -> ScriptProbeStore {
    Arc::new(RwLock::new(HashMap::new()))
}

fn should_skip_domain(domain: &str) -> bool {
    let d = domain.trim().to_ascii_lowercase();
    d.is_empty()
        || d == "localhost"
        || d.starts_with("127.")
        || d.ends_with(".local")
        || d.ends_with(".test")
}

/// Strip HTML `<!-- ... -->` comments so commented-out `<script>` tags don't trigger false positives.
fn strip_html_comments(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 4..];
        if let Some(end) = after.find("-->") {
            rest = &after[end + 3..];
        } else {
            out.push_str(rest);
            return out;
        }
    }
    out.push_str(rest);
    out
}

/// Inspect HTML for a `d.js` or `_d.js` script tag and check whether `data-site` matches `site_id`
/// on that same `<script>` tag.
pub fn detect_djs_in_html(html: &str, site_id: &str) -> (bool, bool) {
    let stripped = strip_html_comments(html);
    let lower = stripped.to_ascii_lowercase();
    let sid = site_id.to_ascii_lowercase();
    let dq = format!("data-site=\"{sid}\"");
    let sq = format!("data-site='{sid}'");
    let uq_prefix = format!("data-site={sid}");
    let mut found_any = false;
    let mut rest = lower.as_str();
    while let Some(start) = rest.find("<script") {
        let tag_tail = &rest[start..];
        let Some(end) = tag_tail.find('>') else {
            break;
        };
        let tag = &tag_tail[..=end];
        if tag.contains("/d.js") || tag.contains("/_d.js") {
            found_any = true;
            let matched_unquoted = tag.match_indices(&uq_prefix).any(|(idx, _)| {
                let next = tag.as_bytes().get(idx + uq_prefix.len()).copied();
                matches!(next, Some(b' ' | b'\t' | b'\n' | b'\r' | b'>' | b'/'))
            });
            if tag.contains(&dq) || tag.contains(&sq) || matched_unquoted {
                return (true, true);
            }
        }
        rest = &tag_tail[end + 1..];
    }
    (found_any, false)
}

/// Fetch a URL following up to 5 redirects while validating and DNS-pinning every hop to public IPs.
async fn fetch_public_html(start_url: &str) -> Result<Result<String, u16>, String> {
    let mut current = start_url.to_string();
    for _ in 0..=5 {
        let (host, addrs) = crate::server::webhooks::resolve_pinned_public_addrs(&current).await?;
        let client = Client::builder()
            .timeout(PROBE_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .resolve_to_addrs(&host, &addrs)
            .user_agent(format!("derecho-probe/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|e| e.without_url().to_string())?;
        let mut resp = client
            .get(&current)
            .send()
            .await
            .map_err(|e| e.without_url().to_string())?;
        if resp.status().is_redirection() {
            let Some(loc) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
            else {
                return Ok(Err(resp.status().as_u16()));
            };
            let base = url::Url::parse(&current).map_err(|_| "invalid base URL".to_string())?;
            let next = base
                .join(loc)
                .map_err(|_| "invalid redirect URL".to_string())?;
            current = next.to_string();
            continue;
        }
        if !resp.status().is_success() {
            return Ok(Err(resp.status().as_u16()));
        }
        let mut buf = Vec::new();
        while let Ok(Some(chunk)) = resp.chunk().await {
            let remaining = MAX_HTML_BYTES.saturating_sub(buf.len());
            if remaining == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..chunk.len().min(remaining)]);
        }
        return Ok(Ok(String::from_utf8_lossy(&buf).into_owned()));
    }
    Err("too many redirects".to_string())
}

/// Fetch each configured site's primary domain and check for `d.js` in its HTML.
pub async fn probe_all_sites(
    catalog: &RuntimeCatalog,
    store: &ScriptProbeStore,
) -> HashMap<String, ScriptProbeResult> {
    let mut results = HashMap::new();
    for site in catalog.site_configs() {
        let Some(domain) = site.domains.first() else {
            continue;
        };
        if should_skip_domain(domain) {
            continue;
        }
        let url = format!("https://{domain}/");
        let now = Utc::now().timestamp();
        let res = match fetch_public_html(&url).await {
            Ok(Ok(html)) => {
                let (installed, matched_site) = detect_djs_in_html(&html, &site.id);
                ScriptProbeResult {
                    domain: domain.clone(),
                    installed,
                    matched_site,
                    checked_ts: now,
                    error: None,
                }
            }
            Ok(Err(code)) => ScriptProbeResult {
                domain: domain.clone(),
                installed: false,
                matched_site: false,
                checked_ts: now,
                error: Some(format!("HTTP {code}")),
            },
            Err(e) => ScriptProbeResult {
                domain: domain.clone(),
                installed: false,
                matched_site: false,
                checked_ts: now,
                error: Some(e),
            },
        };
        results.insert(site.id.clone(), res);
    }

    if let Ok(mut guard) = store.write() {
        for (k, v) in &results {
            guard.insert(k.clone(), v.clone());
        }
    }
    results
}

/// Spawn a background loop that probes all configured sites once after startup and every 24 hours.
pub fn spawn_daily_probe_loop(catalog: RuntimeCatalog, store: ScriptProbeStore) {
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(5)).await;
        loop {
            let results = probe_all_sites(&catalog, &store).await;
            tracing::info!(probed = results.len(), "completed daily d.js site probe");
            tokio::time::sleep(PROBE_INTERVAL).await;
        }
    });
}

/// Manual trigger endpoint (`POST /api/v1/probe`) for on-demand `d.js` install verification.
pub async fn handle_probe(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let results = probe_all_sites(&state.catalog, &state.script_probes).await;
    Json(results).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_djs_tag_and_matching_site() {
        let html = r#"<html><head><script defer data-site="acme" src="https://analytics.example.com/d.js"></script></head></html>"#;
        assert_eq!(detect_djs_in_html(html, "acme"), (true, true));
        assert_eq!(detect_djs_in_html(html, "other"), (true, false));
        let local_html =
            r#"<html><head><script defer src="/_d.js" data-site="blog"></script></head></html>"#;
        assert_eq!(detect_djs_in_html(local_html, "blog"), (true, true));
        assert_eq!(
            detect_djs_in_html("<html><body>hi</body></html>", "other"),
            (false, false)
        );
    }
}
