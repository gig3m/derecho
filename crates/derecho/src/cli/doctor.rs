use crate::agent::spool::LocalSpool;
use derecho_core::config::{Config, Mode};
use reqwest::header::AUTHORIZATION;
use serde::Serialize;
use std::path::Path;
use std::time::Duration;

#[derive(Debug, Serialize)]
pub struct CheckItem {
    pub name: String,
    pub ok: bool,
    pub detail: String,
}

#[derive(Debug, Serialize)]
pub struct DoctorReport {
    pub ok: bool,
    pub mode: Mode,
    pub checks: Vec<CheckItem>,
}

pub async fn run_doctor(
    config_path: &Path,
    json_output: bool,
    config_only: bool,
) -> anyhow::Result<bool> {
    let mut checks = Vec::new();

    let cfg = match Config::from_file(config_path) {
        Ok(c) => {
            checks.push(CheckItem {
                name: "config".into(),
                ok: true,
                detail: format!("loaded valid config from {}", config_path.display()),
            });
            c
        }
        Err(e) => {
            checks.push(CheckItem {
                name: "config".into(),
                ok: false,
                detail: e.to_string(),
            });
            let report = DoctorReport {
                ok: false,
                mode: Mode::Standalone,
                checks,
            };
            print_doctor(&report, json_output);
            return Ok(false);
        }
    };

    if config_only {
        let report = DoctorReport {
            ok: true,
            mode: cfg.mode,
            checks,
        };
        print_doctor(&report, json_output);
        return Ok(true);
    }

    // Check database access in standalone / server modes.
    if matches!(cfg.mode, Mode::Standalone | Mode::Server) {
        let db_ok = if cfg.server.db_path.exists() {
            derecho_core::storage::SqliteStore::open_readonly(&cfg.server.db_path)
                .map(|_| format!("readable SQLite DB at {}", cfg.server.db_path.display()))
                .map_err(|e| e.to_string())
        } else {
            let parent = cfg
                .server
                .db_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            if parent.exists() {
                Ok(format!(
                    "DB not yet created; parent dir {} exists",
                    parent.display()
                ))
            } else {
                Err(format!(
                    "parent directory {} does not exist",
                    parent.display()
                ))
            }
        };
        checks.push(CheckItem {
            name: "sqlite_db".into(),
            ok: db_ok.is_ok(),
            detail: db_ok.unwrap_or_else(|e| e),
        });
    }

    // Check optional GeoIP database if configured for the active mode.
    let active_geo = match cfg.mode {
        Mode::Agent => cfg.agent.geoip_db_path.as_deref(),
        Mode::Server => cfg.server.geoip_db_path.as_deref(),
        Mode::Standalone => cfg
            .server
            .geoip_db_path
            .as_deref()
            .or(cfg.agent.geoip_db_path.as_deref()),
    };
    if let Some(geo_path) = active_geo {
        match derecho_core::geo::GeoIpResolver::open(geo_path) {
            Ok(_) => checks.push(CheckItem {
                name: "geoip_db".into(),
                ok: true,
                detail: format!("loaded valid MMDB at {}", geo_path.display()),
            }),
            Err(e) => checks.push(CheckItem {
                name: "geoip_db".into(),
                ok: false,
                detail: format!("{}: {e}", geo_path.display()),
            }),
        }
    }

    // Check log sources and Web Bot Auth signature header capture capability.
    for src in &cfg.agent.sources {
        let name = format!("log_source:{}", src.path.display());
        match std::fs::File::open(&src.path) {
            Ok(f) => {
                let len = f.metadata().map(|m| m.len()).unwrap_or(0);
                checks.push(CheckItem {
                    name,
                    ok: true,
                    detail: format!("readable ({len} bytes)"),
                });
            }
            Err(e) => checks.push(CheckItem {
                name,
                ok: false,
                detail: format!("cannot open: {e}"),
            }),
        }
        let sig_detail = match src.format {
            derecho_core::config::LogFormat::CaddyJson => {
                "supported (Caddy JSON captures Signature, Signature-Input, Signature-Agent)"
            }
            derecho_core::config::LogFormat::NginxJson => {
                "supported when nginx log_format includes sig/sig_input/sig_agent (see `derecho snippet nginx`)"
            }
            derecho_core::config::LogFormat::NginxCombined => {
                "not available (nginx combined logs omit Signature headers; switch to nginx_json or Caddy JSON)"
            }
        };
        checks.push(CheckItem {
            name: format!("signature_capture:{}", src.default_site_id),
            ok: true,
            detail: sig_detail.to_string(),
        });
    }

    // Report active agent catalog version, feed, expiry warning, and Web Bot Auth signer key cache status.
    let (cat_ver, cat_agents, _) = derecho_core::agents::catalog_stats();
    let (cat_feed, cat_expires) = derecho_core::agents::catalog_feed_and_expiry();
    let cat_expired = derecho_core::agents::catalog_is_expired(chrono::Utc::now().timestamp());
    let cat_detail = if cat_expired {
        format!(
            "version {cat_ver} ({cat_feed} feed, {cat_agents} agents) — EXPIRED (expires={}, still in use)",
            cat_expires.unwrap_or(0)
        )
    } else {
        format!("version {cat_ver} ({cat_feed} feed, {cat_agents} agents)")
    };
    checks.push(CheckItem {
        name: "agent_catalog".into(),
        ok: !cat_expired,
        detail: cat_detail,
    });
    let (signers, keys, key_ts) = derecho_core::webbotauth::signer_key_cache_stats();
    let key_detail = match key_ts {
        Some(ts) => format!("{signers} signer(s), {keys} key(s) cached (updated_ts={ts})"),
        None => format!("{signers} signer(s), {keys} key(s) cached (no refresh yet)"),
    };
    checks.push(CheckItem {
        name: "web_bot_auth_keys".into(),
        ok: true,
        detail: key_detail,
    });

    if cfg.mode == Mode::Standalone && !cfg.agent.sources.is_empty() {
        checks.push(standalone_checkpoints(&cfg.server.db_path));
    }
    if cfg.mode == Mode::Agent {
        match LocalSpool::open(&cfg.agent.spool_path, cfg.agent.spool_max_mb) {
            Ok(spool) => {
                let depth = spool.depth()?;
                let quarantined = spool.quarantined()?;
                let evictions = spool.evictions()?;
                checks.push(CheckItem {
                    name: "agent_spool".into(),
                    ok: true,
                    detail: format!(
                        "spool OK at {} ({depth} pending events, {quarantined} quarantined, {evictions} evicted since counting began)",
                        cfg.agent.spool_path.display()
                    ),
                });
            }
            Err(e) => checks.push(CheckItem {
                name: "agent_spool".into(),
                ok: false,
                detail: e.to_string(),
            }),
        }
        let hub_url = cfg.agent.hub_url.trim_end_matches('/');
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(5))
            .build()?;

        match client.get(format!("{hub_url}/healthz")).send().await {
            Ok(r) if r.status().is_success() => checks.push(CheckItem {
                name: "hub_healthz".into(),
                ok: true,
                detail: format!("{hub_url}/healthz returned {}", r.status()),
            }),
            Ok(r) => checks.push(CheckItem {
                name: "hub_healthz".into(),
                ok: false,
                detail: format!("{hub_url}/healthz returned {}", r.status()),
            }),
            Err(e) => checks.push(CheckItem {
                name: "hub_healthz".into(),
                ok: false,
                detail: format!("unreachable: {e}"),
            }),
        }

        // Probe /ingest/v1/bot-ips so auth validation does not depend on any specific site ID.
        let mut auth_req = client.get(format!("{hub_url}/ingest/v1/bot-ips"));
        if !cfg.agent.token.is_empty() {
            auth_req = auth_req.header(AUTHORIZATION, format!("Bearer {}", cfg.agent.token));
        }
        match auth_req.send().await {
            Ok(r) if r.status().is_success() => checks.push(CheckItem {
                name: "hub_auth".into(),
                ok: true,
                detail: "agent token accepted by hub".into(),
            }),
            Ok(r) => checks.push(CheckItem {
                name: "hub_auth".into(),
                ok: false,
                detail: format!("hub rejected auth with {}", r.status()),
            }),
            Err(e) => checks.push(CheckItem {
                name: "hub_auth".into(),
                ok: false,
                detail: format!("request failed: {e}"),
            }),
        }
    }

    let ok = checks.iter().all(|c| c.ok);
    let report = DoctorReport {
        ok,
        mode: cfg.mode,
        checks,
    };
    print_doctor(&report, json_output);
    Ok(ok)
}

fn print_doctor(report: &DoctorReport, json_output: bool) {
    if json_output {
        println!("{}", serde_json::to_string_pretty(report).unwrap());
        return;
    }
    println!(
        "derecho doctor ({:?}): {}",
        report.mode,
        if report.ok { "OK" } else { "FAILED" }
    );
    for c in &report.checks {
        let icon = if c.ok { "✓" } else { "✗" };
        println!("  {icon} {:24} {}", c.name, c.detail);
    }
}

// Doctor may run as a different user and in a different directory from
// the service. Never create or migrate standalone checkpoint files here.
fn standalone_checkpoints(path: &Path) -> CheckItem {
    let result = if path.is_relative() {
        Ok(format!(
            "Skipped relative path {}. Set an absolute server.db_path to check the service checkpoint database.",
            path.display()
        ))
    } else if matches!(path.try_exists(), Ok(false)) {
        Ok(format!(
            "Checkpoint database not yet created at {}",
            path.display()
        ))
    } else {
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .and_then(|db| {
                db.prepare("SELECT source, inode, offset FROM log_checkpoints LIMIT 1")?
                    .exists([])
            })
            .map(|_| format!("Checkpoint table readable at {}", path.display()))
    };
    CheckItem {
        name: "standalone_checkpoints".into(),
        ok: result.is_ok(),
        detail: result.unwrap_or_else(|e| format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_check_does_not_initialize_the_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("spool");
        assert!(
            standalone_checkpoints(Path::new("./spool"))
                .detail
                .contains("Skipped")
        );
        assert!(standalone_checkpoints(&path).ok);
        assert!(!path.exists());
        drop(rusqlite::Connection::open(&path).unwrap());
        assert!(!standalone_checkpoints(&path).ok);
        derecho_core::storage::migrations::apply_migrations(
            &rusqlite::Connection::open(&path).unwrap(),
        )
        .unwrap();
        assert!(standalone_checkpoints(&path).ok);
    }
}
