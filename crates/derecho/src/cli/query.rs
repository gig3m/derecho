use chrono::Utc;
use derecho_core::config::Config;
use derecho_core::storage::SqliteStore;
use derecho_core::storage::query::{SiteReport, query_site_report};
use reqwest::header::AUTHORIZATION;

pub async fn run_query(
    cfg: &Config,
    site: &str,
    hours: i64,
    limit: usize,
    remote: Option<&str>,
    json_output: bool,
) -> anyhow::Result<()> {
    let report: SiteReport = if let Some(hub_url) = remote {
        let url = format!(
            "{}/api/v1/stats/report?site={}&hours={}&limit={}",
            hub_url.trim_end_matches('/'),
            site,
            hours,
            limit
        );
        let client = reqwest::Client::new();
        let mut req = client.get(&url);
        if !cfg.server.admin_token.is_empty() {
            req = req.header(AUTHORIZATION, format!("Bearer {}", cfg.server.admin_token));
        }
        req.send().await?.error_for_status()?.json().await?
    } else {
        let conn = SqliteStore::open_readonly(&cfg.server.db_path)?;
        let to_ts = Utc::now().timestamp();
        let from_ts = to_ts - hours * 3600;
        query_site_report(&conn, site, from_ts, to_ts, limit)?
    };

    if json_output {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    let ov = &report.overview;
    println!("Site: {} (last {}h)", ov.site_id, hours);
    println!(
        "  Pageviews:       {} (hybrid: {}, server-only: {}, js-only: {})",
        ov.pageviews, ov.hybrid_views, ov.server_only_views, ov.js_only_views
    );
    println!("  Unique visitors: {}", ov.unique_visitors);
    println!("  AI referrals:    {}", ov.ai_referral_views);
    println!("  AI crawlers:     {}", ov.ai_crawler_hits);
    println!("  Other bots:      {}", ov.bot_hits);

    if !report.top_pages.is_empty() {
        println!("\nTop Pages:");
        for p in &report.top_pages {
            println!("  {:6}  {}", p.pageviews, p.path);
        }
    }
    if !report.ai_crawlers.is_empty() {
        println!("\nAI Crawlers:");
        for c in &report.ai_crawlers {
            println!(
                "  {:6}  {:20} (2xx: {}, 4xx: {}, {} bytes)",
                c.hits, c.bot_name, c.status_2xx, c.status_4xx, c.bytes
            );
        }
    }
    Ok(())
}
