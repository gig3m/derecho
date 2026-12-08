use chrono::Utc;
use clap::Parser;
use derecho_core::config::{Config, LogFormat, LogSourceConfig, Mode, SiteConfig};
use derecho_core::storage::query::SiteReport;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, USER_AGENT};
use serde::Serialize;
use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

struct TempDirGuard(PathBuf);
impl TempDirGuard {
    fn new() -> std::io::Result<Self> {
        let dir = std::env::temp_dir().join(format!(
            "derecho-sim-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Parser)]
#[command(
    name = "derecho-sim",
    about = "End-to-end multi-agent load, accuracy, latency, and RSS memory simulator for derecho"
)]
struct Args {
    /// Total raw workload items (mix of hybrid, server-only, JS-only, AI crawlers, bots, noise)
    #[arg(long, default_value_t = 5000)]
    events: usize,

    /// Number of concurrent derecho agent processes to spawn
    #[arg(long, default_value_t = 3)]
    agents: usize,

    /// Path to derecho binary (defaults to sibling `derecho` executable)
    #[arg(long)]
    bin: Option<PathBuf>,

    /// Emit machine-readable JSON report
    #[arg(long)]
    json: bool,
}

struct ChildGuard(Vec<Child>);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        for c in &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[derive(Debug, Serialize)]
struct SimReport {
    ok: bool,
    workload_total: usize,
    agents_spawned: usize,
    elapsed_ms: u128,
    throughput_events_per_sec: f64,
    js_beacon_p50_ms: f64,
    js_beacon_p95_ms: f64,
    js_beacon_p99_ms: f64,
    server_rss_mib: Option<f64>,
    agent_peak_rss_mib: Option<f64>,
    sqlite_total_kib: u64,
    expected: ExpectedCounts,
    observed: ObservedCounts,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct ExpectedCounts {
    pageviews: i64,
    hybrid_views: i64,
    server_only_views: i64,
    js_only_views: i64,
    ai_referral_views: i64,
    ai_crawler_hits: i64,
    bot_hits: i64,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
struct ObservedCounts {
    pageviews: i64,
    hybrid_views: i64,
    server_only_views: i64,
    js_only_views: i64,
    ai_referral_views: i64,
    ai_crawler_hits: i64,
    bot_hits: i64,
    unique_visitors: i64,
    agents_reported: usize,
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    l.local_addr().unwrap().port()
}

/// Read live VmRSS in MiB from `/proc/<pid>/status` on Linux.
fn read_rss_mib(pid: u32) -> Option<f64> {
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            let kb: f64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some((kb / 1024.0 * 100.0).round() / 100.0);
        }
    }
    None
}

fn file_size_bytes(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    let idx = ((sorted.len() - 1) as f64 * p).round() as usize;
    (sorted[idx.min(sorted.len() - 1)] * 100.0).round() / 100.0
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args = Args::parse();
    let derecho_bin = match args.bin {
        Some(p) => p,
        None => std::env::current_exe()?.with_file_name("derecho"),
    };
    anyhow::ensure!(
        derecho_bin.exists(),
        "derecho binary not found at {} (build with `cargo build --release --bin derecho`)",
        derecho_bin.display()
    );

    let dir = TempDirGuard::new()?;
    let port = free_port();
    let base_url = format!("http://127.0.0.1:{port}");
    let db_path = dir.path().join("sim-hub.db");

    let sites = vec![SiteConfig {
        id: "sim".into(),
        domains: vec!["sim.example.com".into()],
        ignore_paths: vec!["/healthz".into()],
        goals: vec![],
        funnels: vec![],
    }];

    // Write server config & spawn real `derecho server` child process.
    let mut srv_cfg = Config {
        mode: Mode::Server,
        sites: sites.clone(),
        ..Default::default()
    };
    srv_cfg.server.bind = format!("127.0.0.1:{port}");
    srv_cfg.server.db_path = db_path.clone();
    srv_cfg.server.flush_interval_ms = 200;
    srv_cfg.server.flush_batch_size = 500;
    srv_cfg.server.dedup_window_secs = 10;
    srv_cfg.server.agent_tokens = vec!["sim-token".into()];
    srv_cfg.server.admin_token = "sim-admin".into();

    let srv_cfg_path = dir.path().join("server.toml");
    std::fs::write(&srv_cfg_path, toml::to_string_pretty(&srv_cfg)?)?;

    let mut children = ChildGuard(Vec::new());
    let server_child = Command::new(&derecho_bin)
        .args(["--config", srv_cfg_path.to_str().unwrap(), "server"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let server_pid = server_child.id();
    children.0.push(server_child);

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()?;

    // Wait for server /healthz.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(r) = client.get(format!("{base_url}/healthz")).send().await
            && r.status().is_success()
        {
            break;
        }
        anyhow::ensure!(Instant::now() < deadline, "derecho server failed to start");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // Spawn N real `derecho agent` processes.
    let mut log_paths = Vec::new();
    let mut agent_pids = Vec::new();
    let num_agents = args.agents.max(1);
    for idx in 0..num_agents {
        let log_path = dir.path().join(format!("agent-{idx}.log"));
        std::fs::File::create(&log_path)?;
        let format = if idx % 2 == 0 {
            LogFormat::CaddyJson
        } else {
            LogFormat::NginxJson
        };
        let mut ag_cfg = Config {
            mode: Mode::Agent,
            sites: sites.clone(),
            ..Default::default()
        };
        ag_cfg.agent.agent_id = format!("sim-agent-{idx:02}");
        ag_cfg.agent.hub_url = base_url.clone();
        ag_cfg.agent.token = "sim-token".into();
        ag_cfg.agent.spool_path = dir.path().join(format!("agent-{idx}-spool.db"));
        ag_cfg.agent.flush_interval_ms = 150;
        ag_cfg.agent.batch_size = 500;
        ag_cfg.agent.sources = vec![LogSourceConfig {
            format,
            path: log_path.clone(),
            default_site_id: "sim".into(),
        }];
        let ag_cfg_path = dir.path().join(format!("agent-{idx}.toml"));
        std::fs::write(&ag_cfg_path, toml::to_string_pretty(&ag_cfg)?)?;

        let child = Command::new(&derecho_bin)
            .args(["--config", ag_cfg_path.to_str().unwrap(), "agent"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        agent_pids.push(child.id());
        children.0.push(child);
        log_paths.push((log_path, format));
    }

    // Give agents a moment to sync the hub's daily salt.
    tokio::time::sleep(Duration::from_millis(400)).await;

    let now = Utc::now().timestamp();
    let ai_crawlers = [
        "GPTBot/1.2",
        "ClaudeBot/1.0",
        "PerplexityBot/1.0",
        "OAI-SearchBot/1.0",
    ];
    let classic_bots = ["Googlebot/2.1", "UptimeRobot/2.0"];
    let ai_referrers = [
        "https://chatgpt.com/",
        "https://perplexity.ai/search",
        "https://claude.ai/",
    ];

    let mut expected = ExpectedCounts {
        pageviews: 0,
        hybrid_views: 0,
        server_only_views: 0,
        js_only_views: 0,
        ai_referral_views: 0,
        ai_crawler_hits: 0,
        bot_hits: 0,
    };

    let start = Instant::now();
    let mut log_buffers: Vec<String> = vec![String::new(); num_agents];
    let mut js_tasks: Vec<(String, String, String, Option<String>)> = Vec::new();

    for i in 0..args.events {
        let bucket = i % 20;
        let agent_idx = i % num_agents;
        let ip = format!("198.51.{}.{}", (i / 250) % 250 + 1, (i % 250) + 1);
        let ua = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 Chrome/131.0.0.0";
        let path = format!("/p/{}", i % 50);

        match bucket {
            // 35% (7/20): Hybrid human (server log + matching JS beacon)
            0..=6 => {
                let referer = if i % 3 == 0 {
                    expected.ai_referral_views += 1;
                    Some(ai_referrers[i % ai_referrers.len()])
                } else {
                    None
                };
                append_log_line(
                    &mut log_buffers[agent_idx],
                    log_paths[agent_idx].1,
                    now,
                    &ip,
                    ua,
                    &path,
                    referer,
                    2048,
                );
                js_tasks.push((ip, ua.to_string(), path, referer.map(str::to_string)));
                expected.pageviews += 1;
                expected.hybrid_views += 1;
            }
            // 20% (4/20): Ad-blocked human (server log only)
            7..=10 => {
                append_log_line(
                    &mut log_buffers[agent_idx],
                    log_paths[agent_idx].1,
                    now,
                    &ip,
                    ua,
                    &path,
                    None,
                    1800,
                );
                expected.pageviews += 1;
                expected.server_only_views += 1;
            }
            // 10% (2/20): SPA route change (JS beacon only)
            11..=12 => {
                js_tasks.push((ip, ua.to_string(), format!("/spa/{}", i % 20), None));
                expected.pageviews += 1;
                expected.js_only_views += 1;
            }
            // 20% (4/20): AI crawlers
            13..=16 => {
                let bot = ai_crawlers[i % ai_crawlers.len()];
                append_log_line(
                    &mut log_buffers[agent_idx],
                    log_paths[agent_idx].1,
                    now,
                    &ip,
                    bot,
                    &path,
                    None,
                    4096,
                );
                expected.ai_crawler_hits += 1;
            }
            // 5% (1/20): Classic bots
            17 => {
                let bot = classic_bots[i % classic_bots.len()];
                append_log_line(
                    &mut log_buffers[agent_idx],
                    log_paths[agent_idx].1,
                    now,
                    &ip,
                    bot,
                    &path,
                    None,
                    1024,
                );
                expected.bot_hits += 1;
            }
            // 10% (2/20): Static asset & healthcheck noise (must be filtered out)
            _ => {
                let noise_path = if i % 2 == 0 {
                    "/assets/bundle.js"
                } else {
                    "/healthz"
                };
                append_log_line(
                    &mut log_buffers[agent_idx],
                    log_paths[agent_idx].1,
                    now,
                    &ip,
                    ua,
                    noise_path,
                    None,
                    512,
                );
            }
        }
    }

    // Write all agent log files.
    for (idx, buf) in log_buffers.into_iter().enumerate() {
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&log_paths[idx].0)?;
        f.write_all(buf.as_bytes())?;
        f.flush()?;
    }

    // Fire JS beacons concurrently (bounded concurrency = 32) and record per-request latency.
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(32));
    let mut handles = Vec::with_capacity(js_tasks.len());
    for (ip, ua, path, referer) in js_tasks {
        let permit = sem.clone().acquire_owned().await?;
        let client = client.clone();
        let url = format!("{base_url}/api/event");
        handles.push(tokio::spawn(async move {
            let t0 = Instant::now();
            let body = serde_json::json!({
                "s": "sim",
                "p": path,
                "r": referer.unwrap_or_default(),
                "w": "1440x900"
            })
            .to_string();
            let resp = client
                .post(&url)
                .header(CONTENT_TYPE, "application/json")
                .header(USER_AGENT, ua)
                .header("x-forwarded-for", ip)
                .body(body)
                .send()
                .await;
            drop(permit);
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            (resp.map(|r| r.status().is_success()).unwrap_or(false), ms)
        }));
    }

    let mut latencies_ms = Vec::with_capacity(handles.len());
    for h in handles {
        let (ok, ms) = h.await?;
        anyhow::ensure!(ok, "JS beacon request failed");
        latencies_ms.push(ms);
    }
    latencies_ms.sort_by(|a, b| a.total_cmp(b));

    // Wait for all N agents to ship all non-noise server-side events BEFORE flushing the
    // dedup window (flushing early would drain pending JS beacons before their matching
    // agent batches arrive).
    let expected_agent_events = expected.hybrid_views
        + expected.server_only_views
        + expected.ai_crawler_hits
        + expected.bot_hits;
    let wait_deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(resp) = client
            .get(format!("{base_url}/api/v1/agents"))
            .header(AUTHORIZATION, "Bearer sim-admin")
            .send()
            .await
            && let Ok(agents) = resp
                .json::<Vec<derecho_core::storage::query::AgentStatus>>()
                .await
        {
            let shipped: i64 = agents.iter().map(|a| a.events_total).sum();
            let pending_spool: i64 = agents.iter().map(|a| a.spool_depth).sum();
            if agents.len() == num_agents && shipped >= expected_agent_events && pending_spool == 0
            {
                break;
            }
        }
        if Instant::now() >= wait_deadline {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    // Now flush the hub's dedup window & writer buffer once and fetch the final report.
    let _ = client
        .post(format!("{base_url}/api/v1/flush"))
        .header(AUTHORIZATION, "Bearer sim-admin")
        .send()
        .await;

    let report: SiteReport = client
        .get(format!("{base_url}/api/v1/stats/report?site=sim&hours=24"))
        .header(AUTHORIZATION, "Bearer sim-admin")
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;

    let elapsed = start.elapsed();

    // Sample live RSS memory of real child processes before shutdown.
    let server_rss_mib = read_rss_mib(server_pid);
    let agent_peak_rss_mib = agent_pids
        .iter()
        .filter_map(|&pid| read_rss_mib(pid))
        .reduce(f64::max);

    let sqlite_total_bytes =
        file_size_bytes(&db_path) + file_size_bytes(&dir.path().join("sim-hub.db-wal"));

    let observed = ObservedCounts {
        pageviews: report.overview.pageviews,
        hybrid_views: report.overview.hybrid_views,
        server_only_views: report.overview.server_only_views,
        js_only_views: report.overview.js_only_views,
        ai_referral_views: report.overview.ai_referral_views,
        ai_crawler_hits: report.overview.ai_crawler_hits,
        bot_hits: report.overview.bot_hits,
        unique_visitors: report.overview.unique_visitors,
        agents_reported: report.agents.len(),
    };

    let ok = observed.pageviews == expected.pageviews
        && observed.hybrid_views == expected.hybrid_views
        && observed.server_only_views == expected.server_only_views
        && observed.js_only_views == expected.js_only_views
        && observed.ai_referral_views == expected.ai_referral_views
        && observed.ai_crawler_hits == expected.ai_crawler_hits
        && observed.bot_hits == expected.bot_hits
        && observed.agents_reported == num_agents;

    let sim_report = SimReport {
        ok,
        workload_total: args.events,
        agents_spawned: num_agents,
        elapsed_ms: elapsed.as_millis(),
        throughput_events_per_sec: ((args.events as f64 / elapsed.as_secs_f64()) * 10.0).round()
            / 10.0,
        js_beacon_p50_ms: percentile(&latencies_ms, 0.50),
        js_beacon_p95_ms: percentile(&latencies_ms, 0.95),
        js_beacon_p99_ms: percentile(&latencies_ms, 0.99),
        server_rss_mib,
        agent_peak_rss_mib,
        sqlite_total_kib: sqlite_total_bytes / 1024,
        expected,
        observed,
    };

    if args.json {
        println!("{}", serde_json::to_string_pretty(&sim_report)?);
    } else {
        println!(
            "derecho-sim: {} ({} events across {} agents in {} ms, {:.1} ev/s)",
            if sim_report.ok { "PASS" } else { "FAIL" },
            sim_report.workload_total,
            sim_report.agents_spawned,
            sim_report.elapsed_ms,
            sim_report.throughput_events_per_sec,
        );
        println!(
            "  JS beacon latency: p50={:.2}ms  p95={:.2}ms  p99={:.2}ms",
            sim_report.js_beacon_p50_ms, sim_report.js_beacon_p95_ms, sim_report.js_beacon_p99_ms
        );
        println!(
            "  Memory (VmRSS):    server={:.2} MiB  agent_peak={:.2} MiB  sqlite={} KiB",
            sim_report.server_rss_mib.unwrap_or(0.0),
            sim_report.agent_peak_rss_mib.unwrap_or(0.0),
            sim_report.sqlite_total_kib
        );
        println!(
            "  Counts:            pageviews={}/{} (hybrid={}/{}, srv={}/{}, js={}/{}) ai_ref={}/{} ai_crawl={}/{} bots={}/{} agents={}/{}",
            sim_report.observed.pageviews,
            sim_report.expected.pageviews,
            sim_report.observed.hybrid_views,
            sim_report.expected.hybrid_views,
            sim_report.observed.server_only_views,
            sim_report.expected.server_only_views,
            sim_report.observed.js_only_views,
            sim_report.expected.js_only_views,
            sim_report.observed.ai_referral_views,
            sim_report.expected.ai_referral_views,
            sim_report.observed.ai_crawler_hits,
            sim_report.expected.ai_crawler_hits,
            sim_report.observed.bot_hits,
            sim_report.expected.bot_hits,
            sim_report.observed.agents_reported,
            sim_report.agents_spawned,
        );
    }

    if !sim_report.ok {
        std::process::exit(1);
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn append_log_line(
    out: &mut String,
    format: LogFormat,
    ts: i64,
    ip: &str,
    ua: &str,
    path: &str,
    referer: Option<&str>,
    bytes: u64,
) {
    match format {
        LogFormat::CaddyJson => {
            let ref_hdr = match referer {
                Some(r) => format!(r#","Referer":["{r}"]"#),
                None => String::new(),
            };
            out.push_str(&format!(
                r#"{{"ts":{ts},"request":{{"remote_ip":"{ip}","method":"GET","host":"sim.example.com","uri":"{path}","headers":{{"User-Agent":["{ua}"]{ref_hdr}}}}},"status":200,"size":{bytes}}}"#
            ));
            out.push('\n');
        }
        LogFormat::NginxJson => {
            let ref_val = referer.unwrap_or("-");
            out.push_str(&format!(
                r#"{{"ts":{ts},"host":"sim.example.com","method":"GET","uri":"{path}","status":200,"bytes":{bytes},"ip":"{ip}","ua":"{ua}","referer":"{ref_val}"}}"#
            ));
            out.push('\n');
        }
        LogFormat::NginxCombined => {
            let ref_val = referer.unwrap_or("-");
            let dt = chrono::DateTime::<Utc>::from_timestamp(ts, 0)
                .unwrap_or_else(Utc::now)
                .format("%d/%b/%Y:%H:%M:%S +0000");
            out.push_str(&format!(
                r#"{ip} - - [{dt}] "GET {path} HTTP/2.0" 200 {bytes} "{ref_val}" "{ua}""#
            ));
            out.push('\n');
        }
    }
}
