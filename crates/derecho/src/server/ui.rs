use crate::server::AppState;
use askama::Template;
use axum::Form;
use axum::extract::{ConnectInfo, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{Html, IntoResponse, Redirect, Response};
use chrono::Utc;
use derecho_core::auth::{
    constant_time_eq, sign_session_cookie, verify_password, verify_session_cookie,
};
use derecho_core::client::extract_client_ip;
use derecho_core::storage::query::{
    RecentEvent, ReportFilter, SiteReport, query_fleet_overview, query_goals,
    query_recent_events_page, query_site_report_filtered, site_has_browser_data,
};
use rust_embed::Embed;
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};

#[derive(Embed)]
#[folder = "assets/"]
pub struct Assets;

#[derive(Debug, Clone)]
struct SiteCardView {
    site_id: String,
    primary_domain: String,
    has_browser_data: bool,
    pageviews: i64,
    pv_delta: Option<String>,
    unique_visitors: i64,
    ai_referrals: i64,
    ai_crawlers: i64,
    ai_total: i64,
    server_requests: i64,
    unverified_requests: i64,
    automated_requests: i64,
    req_delta: Option<String>,
    live_visitors: i64,
    capture_badge_label: String,
    capture_badge_class: String,
    capture_tooltip: String,
    agent_summary: String,
    agent_last_seen: Option<i64>,
    agent_state: String,
    health_note: Option<String>,
    health_level: String,
    timeseries_json: String,
}

#[derive(Debug, Clone)]
struct FleetAgentView {
    agent_id: String,
    status: String,
    status_class: String,
    version: String,
    version_mismatch: bool,
    spool_depth: i64,
    last_seen_ts: i64,
    sites_csv: String,
}

#[derive(Debug, Clone)]
struct HealthCheckItem {
    level: String,
    label: String,
    detail: String,
}

#[derive(Template)]
#[template(path = "overview.html")]
struct OverviewTemplate {
    sites: Vec<String>,
    hours: i64,
    has_auth: bool,
    hub_version: String,
    total_live: i64,
    sites_with_js: usize,
    total_sites: usize,
    total_pv: i64,
    pv_delta: Option<String>,
    total_uv: i64,
    uv_delta: Option<String>,
    total_ai_ref: i64,
    ai_ref_delta: Option<String>,
    total_ai_crawl: i64,
    ai_crawl_delta: Option<String>,
    total_requests: i64,
    total_unverified: i64,
    total_automated: i64,
    req_delta: Option<String>,
    cards: Vec<SiteCardView>,
    agents: Vec<FleetAgentView>,
    checks: Vec<HealthCheckItem>,
    overall_status_class: String,
    overall_status_label: String,
}

impl OverviewTemplate {
    fn enc(value: &str) -> String {
        url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
    }

    fn url_self(&self) -> String {
        format!("/?hours={}", self.hours)
    }

    fn url_hours(&self, hours: i64) -> String {
        format!("/?hours={hours}")
    }

    fn url_site(&self, site_id: &str) -> String {
        format!("/?site={}&hours={}", Self::enc(site_id), self.hours)
    }
}

#[derive(Template)]
#[template(path = "dashboard.html")]
struct DashboardTemplate {
    site_id: String,
    sites: Vec<String>,
    hours: i64,
    is_log_only: bool,
    activity_filter: String,
    recent_page: usize,
    recent_has_next: bool,
    filter: ReportFilter,
    active_filters: Vec<(String, String)>,
    pv_delta: Option<String>,
    uv_delta: Option<String>,
    ai_ref_delta: Option<String>,
    ai_crawl_delta: Option<String>,
    server_requests: i64,
    unverified_requests: i64,
    automated_requests: i64,
    req_delta: Option<String>,
    has_auth: bool,
    report: SiteReport,
    recent_events: Vec<RecentEvent>,
    max_pageviews: i64,
    timeseries_json: String,
}

impl DashboardTemplate {
    fn enc(value: &str) -> String {
        url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
    }

    fn build_url(&self, hours: i64, activity: &str, f: &ReportFilter) -> String {
        let mut out = format!(
            "/?site={}&hours={hours}&activity={}",
            Self::enc(&self.site_id),
            Self::enc(activity)
        );
        if let Some(ref v) = f.page {
            out.push_str(&format!("&page={}", Self::enc(v)));
        }
        if let Some(ref v) = f.referrer {
            out.push_str(&format!("&ref={}", Self::enc(v)));
        }
        if let Some(ref v) = f.country {
            out.push_str(&format!("&country={}", Self::enc(v)));
        }
        if let Some(ref v) = f.city {
            out.push_str(&format!("&city={}", Self::enc(v)));
        }
        if let Some(ref v) = f.browser {
            out.push_str(&format!("&browser={}", Self::enc(v)));
        }
        if let Some(ref v) = f.os {
            out.push_str(&format!("&os={}", Self::enc(v)));
        }
        if let Some(ref v) = f.device {
            out.push_str(&format!("&device={}", Self::enc(v)));
        }
        out
    }

    fn url_hours(&self, hours: i64) -> String {
        self.build_url(hours, &self.activity_filter, &self.filter)
    }

    fn url_activity(&self, activity: &str) -> String {
        self.build_url(self.hours, activity, &self.filter)
    }

    fn url_recent_prev(&self) -> String {
        let prev = self.recent_page.saturating_sub(1).max(1);
        let mut out = self.build_url(self.hours, &self.activity_filter, &self.filter);
        if prev > 1 {
            out.push_str(&format!("&rpage={prev}"));
        }
        out
    }

    fn url_recent_next(&self) -> String {
        let next = self.recent_page + 1;
        let mut out = self.build_url(self.hours, &self.activity_filter, &self.filter);
        out.push_str(&format!("&rpage={next}"));
        out
    }

    fn url_filter(&self, key: &str, value: &str) -> String {
        let mut f = self.filter.clone();
        match key {
            "page" => f.page = Some(value.to_string()),
            "ref" => f.referrer = Some(value.to_string()),
            "country" => {
                f.country = Some(value.to_string());
                f.city = None;
            }
            "browser" => f.browser = Some(value.to_string()),
            "os" => f.os = Some(value.to_string()),
            "device" => f.device = Some(value.to_string()),
            _ => {}
        }
        self.build_url(self.hours, &self.activity_filter, &f)
    }

    fn url_location(&self, country: &str, city: &str) -> String {
        let mut f = self.filter.clone();
        f.country = Some(country.to_string());
        f.city = if city.is_empty() {
            None
        } else {
            Some(city.to_string())
        };
        self.build_url(self.hours, &self.activity_filter, &f)
    }
}

#[derive(Debug, Deserialize)]
pub struct DashboardQuery {
    pub site: Option<String>,
    pub hours: Option<i64>,
    pub activity: Option<String>,
    pub rpage: Option<usize>,
    pub page: Option<String>,
    #[serde(rename = "ref")]
    pub ref_host: Option<String>,
    pub country: Option<String>,
    pub city: Option<String>,
    pub browser: Option<String>,
    pub os: Option<String>,
    pub device: Option<String>,
    pub token: Option<String>,
}

fn format_delta(current: i64, previous: i64) -> Option<String> {
    if previous <= 0 {
        return None;
    }
    let pct = (((current - previous) as f64 / previous as f64) * 100.0).round() as i64;
    if pct > 0 {
        Some(format!("+{pct}%"))
    } else {
        Some(format!("{pct}%"))
    }
}

const SESSION_TTL_SECS: i64 = 30 * 24 * 3600;

fn render_login_html(state: &AppState, error_msg: Option<&str>) -> String {
    let has_pw = state.password_store.effective_hash().is_some();
    let has_tok = !state.config.server.admin_token.is_empty();
    let (label, placeholder, copy) = match (has_pw, has_tok) {
        (true, true) => (
            "Password",
            "Enter your password",
            "Sign in with your dashboard password (or paste an admin token).",
        ),
        (true, false) => (
            "Password",
            "Enter your password",
            "Enter your password to view site traffic, AI crawlers, and connected agents.",
        ),
        _ => (
            "Admin token",
            "drcho_adm_...",
            "Enter your admin token to view site traffic, AI crawlers, and connected agents.",
        ),
    };
    let error_html = match error_msg {
        Some(msg) => format!(
            r#"<p class="login-error" role="alert" style="color:#f87171;font-size:13px;margin:0 0 14px;">{msg}</p>"#
        ),
        None => String::new(),
    };
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Sign in: derecho</title>
  <link rel="icon" href="/favicon.ico" sizes="32x32" />
  <link rel="icon" type="image/svg+xml" href="/assets/favicon.svg" />
  <link rel="icon" type="image/png" sizes="32x32" href="/assets/favicon-32x32.png" />
  <link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png" />
  <link rel="manifest" href="/manifest.webmanifest" />
  <meta name="theme-color" content="#141619" />
  <meta name="apple-mobile-web-app-capable" content="yes" />
  <meta name="apple-mobile-web-app-title" content="derecho" />
  <link rel="stylesheet" href="/assets/style.css" />
</head>
<body class="login-page">
  <main class="login-shell">
    <div class="login-brand">
      <span class="wordmark">derecho<span class="wordmark-slash">/</span></span>
    </div>
    <h1>Sign in to analytics</h1>
    <p class="login-copy">{copy}</p>
    {error_html}
    <form method="post" action="/login" class="login-form">
      <label for="credential-input">{label}</label>
      <input id="credential-input" type="password" name="credential" placeholder="{placeholder}" required autofocus autocomplete="current-password" />
      <button type="submit" class="btn-primary">Sign in</button>
    </form>
  </main>
</body>
</html>"##
    )
}

#[derive(Deserialize)]
pub struct LoginForm {
    pub credential: String,
}

fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let raw = headers.get(header::COOKIE)?.to_str().ok()?;
    raw.split(';').find_map(|pair| {
        let (k, v) = pair.trim().split_once('=')?;
        if k == name && !v.is_empty() {
            Some(v)
        } else {
            None
        }
    })
}

fn is_https_request(headers: &HeaderMap) -> bool {
    headers
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|p| p.eq_ignore_ascii_case("https"))
}

pub(crate) fn infer_origin(headers: &HeaderMap) -> String {
    let host = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .filter(|h| !h.is_empty())
        .unwrap_or("127.0.0.1:8090");
    let bare = host.split(':').next().unwrap_or(host);
    let has_explicit_port = host.contains(':') && !host.ends_with(']');
    let is_ip_or_local = bare.eq_ignore_ascii_case("localhost")
        || bare.starts_with('[')
        || bare.parse::<IpAddr>().is_ok();
    let scheme = if is_https_request(headers) {
        "https"
    } else if is_ip_or_local || has_explicit_port {
        "http"
    } else {
        "https"
    };
    format!("{scheme}://{host}")
}

pub(crate) fn build_session_cookie(state: &AppState, headers: &HeaderMap) -> String {
    let exp = Utc::now().timestamp() + SESSION_TTL_SECS;
    let signed = sign_session_cookie(&state.session_key(), exp);
    let secure = if is_https_request(headers) {
        "; Secure"
    } else {
        ""
    };
    format!(
        "derecho_session={signed}; Path=/; HttpOnly; SameSite=Lax; Max-Age={SESSION_TTL_SECS}{secure}"
    )
}

pub async fn handle_login(
    State(state): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<LoginForm>,
) -> Response {
    if !state.has_dashboard_auth() {
        return Redirect::to("/").into_response();
    }

    let xff_joined: String = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join(",");
    let xff = (!xff_joined.is_empty()).then_some(xff_joined.as_str());
    let xri = headers.get("x-real-ip").and_then(|v| v.to_str().ok());
    let client_ip: IpAddr = extract_client_ip(
        Some(peer.ip()),
        xff,
        xri,
        &state.config.server.trusted_proxies,
    )
    .and_then(|s| s.parse().ok())
    .unwrap_or_else(|| peer.ip());

    static ARGON2_SEM: std::sync::LazyLock<tokio::sync::Semaphore> =
        std::sync::LazyLock::new(|| tokio::sync::Semaphore::new(2));

    if !state.login_limiter.check_and_record_attempt(client_ip) {
        return (
            StatusCode::TOO_MANY_REQUESTS,
            Html(render_login_html(
                &state,
                Some("Too many failed sign-in attempts. Wait a few minutes and try again."),
            )),
        )
            .into_response();
    }

    let trimmed_token = form.credential.trim();
    let mut valid = false;

    if !state.config.server.admin_token.is_empty()
        && constant_time_eq(
            trimmed_token.as_bytes(),
            state.config.server.admin_token.as_bytes(),
        )
    {
        valid = true;
    } else if let Some(hash) = state.password_store.effective_hash()
        && !form.credential.is_empty()
    {
        let Ok(_permit) = ARGON2_SEM.try_acquire() else {
            return (
                StatusCode::TOO_MANY_REQUESTS,
                Html(render_login_html(
                    &state,
                    Some("Server busy verifying sign-ins. Try again in a moment."),
                )),
            )
                .into_response();
        };
        let pw = form.credential;
        valid = tokio::task::spawn_blocking(move || verify_password(&pw, &hash))
            .await
            .unwrap_or(false);
    }

    if valid {
        state.login_limiter.clear(client_ip);
        let cookie = build_session_cookie(&state, &headers);
        return (
            StatusCode::SEE_OTHER,
            [
                (header::SET_COOKIE, cookie),
                (header::LOCATION, "/".to_string()),
            ],
        )
            .into_response();
    }

    (
        StatusCode::UNAUTHORIZED,
        Html(render_login_html(&state, Some("Invalid credentials."))),
    )
        .into_response()
}

pub(crate) fn authorize_dashboard(
    state: &AppState,
    headers: &HeaderMap,
    query_token: Option<&str>,
) -> bool {
    if !state.has_dashboard_auth() {
        return true;
    }
    let has_tok = !state.config.server.admin_token.is_empty();
    if has_tok {
        if let Some(auth) = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "))
            && constant_time_eq(auth.as_bytes(), state.config.server.admin_token.as_bytes())
        {
            return true;
        }
        if query_token.is_some_and(|t| {
            constant_time_eq(t.as_bytes(), state.config.server.admin_token.as_bytes())
        }) {
            return true;
        }
        if cookie_value(headers, "derecho_token").is_some_and(|t| {
            constant_time_eq(t.as_bytes(), state.config.server.admin_token.as_bytes())
        }) {
            return true;
        }
    }
    if let Some(sess) = cookie_value(headers, "derecho_session")
        && verify_session_cookie(&state.session_key(), sess, Utc::now().timestamp())
    {
        return true;
    }
    false
}

#[derive(Deserialize)]
pub struct SetupPasswordQuery {
    pub code: Option<String>,
}

#[derive(Deserialize)]
pub struct SetupPasswordForm {
    pub code: String,
    pub password: String,
    pub confirm: String,
}

fn render_setup_password_html(code: Option<&str>, error_msg: Option<&str>) -> String {
    let error_html = match error_msg {
        Some(msg) => format!(
            r#"<p class="login-error" role="alert" style="color:#f87171;font-size:13px;margin:0 0 14px;">{msg}</p>"#
        ),
        None => String::new(),
    };
    let body = match code {
        Some(c) => format!(
            r#"<h1>Set dashboard password</h1>
    <p class="login-copy">Choose a password for signing into derecho. This link works once and expires automatically.</p>
    {error_html}
    <form method="post" action="/setup-password" class="login-form">
      <input type="hidden" name="code" value="{c}" />
      <label for="pw-input">New password</label>
      <input id="pw-input" type="password" name="password" placeholder="At least 8 characters" minlength="8" required autofocus autocomplete="new-password" />
      <label for="pw-confirm">Confirm password</label>
      <input id="pw-confirm" type="password" name="confirm" placeholder="Repeat password" minlength="8" required autocomplete="new-password" />
      <button type="submit" class="btn-primary">Save password &amp; sign in</button>
    </form>"#
        ),
        None => format!(
            r#"<h1>Link expired</h1>
    <p class="login-copy">{}</p>
    <a href="/" class="btn-primary" style="display:inline-block;text-align:center;text-decoration:none;">Go to sign in</a>"#,
            error_msg.unwrap_or(
                "This password setup link has expired or was already used. Ask your agent to generate a new one."
            )
        ),
    };
    format!(
        r##"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1" />
  <title>Set password: derecho</title>
  <link rel="icon" href="/favicon.ico" sizes="32x32" />
  <link rel="icon" type="image/svg+xml" href="/assets/favicon.svg" />
  <link rel="icon" type="image/png" sizes="32x32" href="/assets/favicon-32x32.png" />
  <link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png" />
  <link rel="manifest" href="/manifest.webmanifest" />
  <meta name="theme-color" content="#141619" />
  <meta name="apple-mobile-web-app-capable" content="yes" />
  <meta name="apple-mobile-web-app-title" content="derecho" />
  <link rel="stylesheet" href="/assets/style.css" />
</head>
<body class="login-page">
  <main class="login-shell">
    <div class="login-brand">
      <span class="wordmark">derecho<span class="wordmark-slash">/</span></span>
    </div>
    {body}
  </main>
</body>
</html>"##
    )
}

pub async fn handle_setup_password_get(
    State(state): State<AppState>,
    Query(q): Query<SetupPasswordQuery>,
) -> Response {
    if state.password_store.is_toml_owned() {
        return (
            StatusCode::CONFLICT,
            Html(render_setup_password_html(
                None,
                Some("Dashboard password is managed by server.toml and cannot be changed here."),
            )),
        )
            .into_response();
    }
    let code = q.code.as_deref().unwrap_or_default().trim();
    if !state.password_store.peek_setup_code(code) {
        return (
            StatusCode::GONE,
            Html(render_setup_password_html(None, None)),
        )
            .into_response();
    }
    Html(render_setup_password_html(Some(code), None)).into_response()
}

pub async fn handle_setup_password_post(
    State(state): State<AppState>,
    headers: HeaderMap,
    Form(form): Form<SetupPasswordForm>,
) -> Response {
    if state.password_store.is_toml_owned() {
        return (
            StatusCode::CONFLICT,
            Html(render_setup_password_html(
                None,
                Some("Dashboard password is managed by server.toml and cannot be changed here."),
            )),
        )
            .into_response();
    }
    let code = form.code.trim();
    if !state.password_store.peek_setup_code(code) {
        return (
            StatusCode::GONE,
            Html(render_setup_password_html(None, None)),
        )
            .into_response();
    }
    if form.password.len() < 8 {
        return (
            StatusCode::BAD_REQUEST,
            Html(render_setup_password_html(
                Some(code),
                Some("Password must be at least 8 characters."),
            )),
        )
            .into_response();
    }
    if form.password != form.confirm {
        return (
            StatusCode::BAD_REQUEST,
            Html(render_setup_password_html(
                Some(code),
                Some("Passwords do not match."),
            )),
        )
            .into_response();
    }
    if !state.password_store.consume_setup_code(code) {
        return (
            StatusCode::GONE,
            Html(render_setup_password_html(None, None)),
        )
            .into_response();
    }

    let pw = form.password;
    let hash =
        match tokio::task::spawn_blocking(move || derecho_core::auth::hash_password(&pw)).await {
            Ok(Ok(h)) => h,
            _ => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Html(render_setup_password_html(
                        None,
                        Some("Failed to hash password. Ask your agent for a new link."),
                    )),
                )
                    .into_response();
            }
        };

    let store = state.store.clone();
    let hash_for_db = hash.clone();
    if !matches!(
        tokio::task::spawn_blocking(move || {
            store.set_kv_setting(derecho_core::auth::KV_ADMIN_PASSWORD_HASH, &hash_for_db)
        })
        .await,
        Ok(Ok(()))
    ) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Html(render_setup_password_html(
                None,
                Some("Failed to save password to database."),
            )),
        )
            .into_response();
    }

    state.password_store.set_db_hash(hash);
    let cookie = build_session_cookie(&state, &headers);
    (
        StatusCode::SEE_OTHER,
        [
            (header::SET_COOKIE, cookie),
            (header::LOCATION, "/".to_string()),
        ],
    )
        .into_response()
}

pub async fn handle_logout() -> Response {
    (
        axum::response::AppendHeaders([
            (
                header::SET_COOKIE,
                "derecho_session=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0",
            ),
            (
                header::SET_COOKIE,
                "derecho_token=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0",
            ),
        ]),
        Redirect::to("/"),
    )
        .into_response()
}

fn finish_html_response(
    state: &AppState,
    headers: &HeaderMap,
    query_token: Option<&str>,
    html: String,
) -> Response {
    let has_tok = !state.config.server.admin_token.is_empty();
    if let Some(tok) = query_token
        && has_tok
        && constant_time_eq(tok.as_bytes(), state.config.server.admin_token.as_bytes())
    {
        let cookie = build_session_cookie(state, headers);
        return (StatusCode::OK, [(header::SET_COOKIE, cookie)], Html(html)).into_response();
    }
    Html(html).into_response()
}

fn format_bytes_human(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1} GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else if bytes >= 1024 * 1024 {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{bytes} B")
    }
}

async fn render_overview(
    state: AppState,
    headers: HeaderMap,
    hours: i64,
    query_token: Option<String>,
) -> Response {
    let catalog_sites = state.catalog.sites();
    let sites: Vec<String> = catalog_sites.iter().map(|s| s.id.clone()).collect();
    let domain_map: HashMap<String, String> = catalog_sites
        .iter()
        .map(|s| (s.id.clone(), s.domains.first().cloned().unwrap_or_default()))
        .collect();

    let to_ts = Utc::now().timestamp();
    let from_ts = to_ts - hours * 3600;
    let store = state.store.clone();
    let q_sites = sites.clone();

    let fetched = tokio::task::spawn_blocking(move || {
        let conn = store.read_conn()?;
        query_fleet_overview(&conn, &q_sites, from_ts, to_ts)
            .map_err(derecho_core::storage::StorageError::from)
    })
    .await;

    let (raw_cards, raw_agents) = match fetched {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let hub_version = env!("CARGO_PKG_VERSION").to_string();
    const STALE_SECS: i64 = 600; // 10 min
    const OFFLINE_SECS: i64 = 3600; // 60 min

    // Build FleetAgentView list (reported agents + any missing expected_agents)
    let mut seen_agents: HashSet<String> = HashSet::new();
    let mut agents_view: Vec<FleetAgentView> = Vec::new();
    let mut err_count: usize = 0;
    let mut warn_count: usize = 0;

    let mut offline_agents: Vec<String> = Vec::new();
    let mut stale_agents: Vec<String> = Vec::new();
    let mut spool_agents: Vec<String> = Vec::new();
    let mut mismatch_agents: Vec<String> = Vec::new();
    let mut missing_agents: Vec<String> = Vec::new();

    for a in &raw_agents {
        seen_agents.insert(a.agent_id.clone());
        let age = (to_ts - a.last_seen_ts).max(0);
        let (status, status_class) = if age > OFFLINE_SECS {
            offline_agents.push(a.agent_id.clone());
            ("offline", "err")
        } else if age > STALE_SECS {
            stale_agents.push(a.agent_id.clone());
            ("stale", "warn")
        } else {
            ("online", "ok")
        };
        let version_mismatch = !a.version.is_empty() && a.version != hub_version;
        if version_mismatch {
            mismatch_agents.push(format!("{} (v{})", a.agent_id, a.version));
        }
        if a.spool_depth > 0 {
            spool_agents.push(format!("{} ({})", a.agent_id, a.spool_depth));
        }
        agents_view.push(FleetAgentView {
            agent_id: a.agent_id.clone(),
            status: status.to_string(),
            status_class: status_class.to_string(),
            version: if a.version.is_empty() {
                "—".to_string()
            } else {
                format!("v{}", a.version)
            },
            version_mismatch,
            spool_depth: a.spool_depth,
            last_seen_ts: a.last_seen_ts,
            sites_csv: if a.sites.is_empty() {
                "—".to_string()
            } else {
                a.sites.join(", ")
            },
        });
    }

    for expected in &state.config.server.expected_agents {
        if !seen_agents.contains(expected) {
            missing_agents.push(expected.clone());
            agents_view.push(FleetAgentView {
                agent_id: expected.clone(),
                status: "missing".to_string(),
                status_class: "err".to_string(),
                version: "—".to_string(),
                version_mismatch: false,
                spool_depth: 0,
                last_seen_ts: 0,
                sites_csv: "never reported".to_string(),
            });
        }
    }

    // Rollups & per-site cards
    let mut total_pv: i64 = 0;
    let mut prev_pv: i64 = 0;
    let mut total_uv: i64 = 0;
    let mut prev_uv: i64 = 0;
    let mut total_ai_ref: i64 = 0;
    let mut prev_ai_ref: i64 = 0;
    let mut total_ai_crawl: i64 = 0;
    let mut prev_ai_crawl: i64 = 0;
    let mut total_unverified: i64 = 0;
    let mut total_automated: i64 = 0;
    let mut prev_requests: i64 = 0;
    let mut total_live: i64 = 0;
    let mut sites_with_visits: usize = 0;
    let mut sites_with_djs_installed: usize = 0;

    let probe_snapshot = state
        .script_probes
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();

    let mut log_only_sites: Vec<String> = Vec::new();
    let mut misconfigured_djs_sites: Vec<String> = Vec::new();
    let mut quiet_sites: Vec<String> = Vec::new();
    let mut err_5xx_sites: Vec<String> = Vec::new();

    let mut cards: Vec<SiteCardView> = Vec::with_capacity(raw_cards.len());
    for c in raw_cards {
        let has_browser_data = c.overview.has_browser_data();
        let probe = probe_snapshot.get(&c.site_id);
        let probe_installed = probe.is_some_and(|p| p.installed && p.matched_site);
        if probe.is_some_and(|p| p.installed && !p.matched_site) {
            misconfigured_djs_sites.push(c.site_id.clone());
        }
        let djs_installed = probe_installed || has_browser_data;
        if djs_installed {
            sites_with_djs_installed += 1;
        }
        let server_requests = c.overview.server_requests();
        let prev_site_requests = c.previous.server_requests();

        total_pv += c.overview.pageviews;
        prev_pv += c.previous.pageviews;
        total_uv += c.overview.unique_visitors;
        prev_uv += c.previous.unique_visitors;
        total_ai_ref += c.overview.ai_referral_views;
        prev_ai_ref += c.previous.ai_referral_views;
        total_ai_crawl += c.overview.ai_crawler_hits;
        prev_ai_crawl += c.previous.ai_crawler_hits;
        total_unverified += c.overview.server_only_views;
        total_automated += c.overview.bot_hits;
        prev_requests += prev_site_requests;
        total_live += c.live_visitors;
        if has_browser_data {
            sites_with_visits += 1;
        }
        if !has_browser_data && server_requests == 0 && c.overview.ai_crawler_hits == 0 {
            quiet_sites.push(c.site_id.clone());
        }

        // Capture quality summary for the card (always uses full capture denominator so verified_only doesn't skew %)
        let verified_pv = c.overview.hybrid_views + c.overview.js_only_views;
        let total_capture_pv = verified_pv + c.overview.server_only_views;
        let (capture_badge_label, capture_badge_class, capture_tooltip) = if total_capture_pv == 0 {
            (
                "No views".to_string(),
                "cap-quiet".to_string(),
                "No human pageviews in this window".to_string(),
            )
        } else if c.overview.hybrid_views > 0 {
            let pct = ((verified_pv as f64 / total_capture_pv as f64) * 100.0).round() as i64;
            (
                format!("Verified {pct}%"),
                "cap-hybrid".to_string(),
                format!(
                    "{} verified (log + browser), {} browser-only, {} log-only",
                    c.overview.hybrid_views, c.overview.js_only_views, c.overview.server_only_views
                ),
            )
        } else if c.overview.js_only_views > 0 && c.overview.server_only_views == 0 {
            (
                "Browser".to_string(),
                "cap-js".to_string(),
                format!(
                    "{} browser-script pageviews (no log agent)",
                    c.overview.js_only_views
                ),
            )
        } else if verified_pv > 0 {
            let pct = ((verified_pv as f64 / total_capture_pv as f64) * 100.0).round() as i64;
            (
                format!("Browser {pct}%"),
                "cap-js".to_string(),
                format!(
                    "{} browser-only, {} log-only",
                    c.overview.js_only_views, c.overview.server_only_views
                ),
            )
        } else if probe_installed {
            (
                "d.js ready".to_string(),
                "cap-hybrid".to_string(),
                "d.js verified in site HTML (0 browser visits in this window)".to_string(),
            )
        } else {
            log_only_sites.push(c.site_id.clone());
            (
                "Logs only".to_string(),
                "cap-server".to_string(),
                format!(
                    "{} server-log views (no d.js script detected)",
                    c.overview.server_only_views
                ),
            )
        };

        // Agent summary for this site
        let (agent_summary, agent_last_seen, agent_state) = if let Some(first) = c.agents.first() {
            let age = (to_ts - first.last_seen_ts).max(0);
            let st = if age > OFFLINE_SECS {
                "err"
            } else if age > STALE_SECS {
                "warn"
            } else {
                "ok"
            };
            let label = if c.agents.len() > 1 {
                format!("{} +{}", first.agent_id, c.agents.len() - 1)
            } else {
                first.agent_id.clone()
            };
            (label, Some(first.last_seen_ts), st.to_string())
        } else if c.overview.js_only_views > 0 {
            ("Browser beacon".to_string(), None, "js".to_string())
        } else {
            ("No agent".to_string(), None, "muted".to_string())
        };

        // Site-level health note (priority: offline agent > 5xx errors > stale agent)
        let has_5xx_spike =
            derecho_core::storage::query::is_5xx_spike(c.errors_5xx_24h, c.total_hits_24h);
        if has_5xx_spike {
            err_5xx_sites.push(format!("{} ({} 5xx)", c.site_id, c.errors_5xx_24h));
        }

        let (health_level, health_note) = if agent_state == "err" {
            ("err".to_string(), Some("Agent offline".to_string()))
        } else if has_5xx_spike {
            (
                "warn".to_string(),
                Some(format!("{} 5xx (24h)", c.errors_5xx_24h)),
            )
        } else if agent_state == "warn" {
            ("warn".to_string(), Some("Agent stale".to_string()))
        } else {
            ("ok".to_string(), None)
        };

        let ai_total = c.overview.ai_referral_views + c.overview.ai_crawler_hits;
        let timeseries_json = serde_json::to_string(&c.timeseries).unwrap_or_else(|_| "[]".into());

        cards.push(SiteCardView {
            primary_domain: domain_map.get(&c.site_id).cloned().unwrap_or_default(),
            has_browser_data,
            pv_delta: format_delta(c.overview.pageviews, c.previous.pageviews),
            req_delta: format_delta(server_requests, prev_site_requests),
            site_id: c.site_id,
            pageviews: c.overview.pageviews,
            unique_visitors: c.overview.unique_visitors,
            ai_referrals: c.overview.ai_referral_views,
            ai_crawlers: c.overview.ai_crawler_hits,
            ai_total,
            server_requests,
            unverified_requests: c.overview.server_only_views,
            automated_requests: c.overview.bot_hits,
            live_visitors: c.live_visitors,
            capture_badge_label,
            capture_badge_class,
            capture_tooltip,
            agent_summary,
            agent_last_seen,
            agent_state,
            health_note,
            health_level,
            timeseries_json,
        });
    }

    cards.sort_by(|a, b| {
        b.pageviews
            .cmp(&a.pageviews)
            .then_with(|| b.server_requests.cmp(&a.server_requests))
            .then_with(|| b.ai_total.cmp(&a.ai_total))
            .then_with(|| a.site_id.cmp(&b.site_id))
    });

    // Build doctor-style live fleet diagnostics
    let mut checks: Vec<HealthCheckItem> = Vec::new();

    // 1. Agent heartbeats & expected agents (surface all anomalies without masking)
    let mut agent_issues: Vec<String> = Vec::new();
    if !missing_agents.is_empty() {
        agent_issues.push(format!("missing: {}", missing_agents.join(", ")));
    }
    if !offline_agents.is_empty() {
        agent_issues.push(format!("offline (>1h): {}", offline_agents.join(", ")));
    }
    if !stale_agents.is_empty() {
        agent_issues.push(format!("stale (>10m): {}", stale_agents.join(", ")));
    }
    if !spool_agents.is_empty() {
        agent_issues.push(format!("spool backlog: {}", spool_agents.join(", ")));
    }
    if !mismatch_agents.is_empty() {
        agent_issues.push(format!("version mismatch: {}", mismatch_agents.join(", ")));
    }

    if !missing_agents.is_empty() || !offline_agents.is_empty() {
        err_count += 1;
        checks.push(HealthCheckItem {
            level: "err".into(),
            label: "Agent reporting".into(),
            detail: agent_issues.join(" · "),
        });
    } else if !agent_issues.is_empty() {
        warn_count += 1;
        checks.push(HealthCheckItem {
            level: "warn".into(),
            label: "Agent reporting".into(),
            detail: agent_issues.join(" · "),
        });
    } else if agents_view.is_empty() {
        checks.push(HealthCheckItem {
            level: "ok".into(),
            label: "Agent reporting".into(),
            detail: "Standalone / browser-beacon mode (no remote log agents)".into(),
        });
    } else {
        checks.push(HealthCheckItem {
            level: "ok".into(),
            label: "Agent reporting".into(),
            detail: format!(
                "{} of {} agents online on v{} with 0 spooled",
                agents_view.len(),
                agents_view.len(),
                hub_version
            ),
        });
    }

    // 2. GeoIP + ASN enrichment & AI crawler IP feeds
    let (geo_loaded, has_asn, geo_ver) = state.geo.status();
    let ver_str = geo_ver.map(|v| format!(" ({v})")).unwrap_or_default();
    let (ai_feeds, ai_cidrs, _ai_ts) = derecho_core::botip::dynamic_bot_ip_stats();
    let ai_suffix = if ai_feeds > 0 {
        format!(" · AI ranges: {ai_cidrs} CIDRs ({ai_feeds} live feeds)")
    } else {
        " · AI ranges: built-in fallback".to_string()
    };
    match (geo_loaded, has_asn) {
        (true, true) => checks.push(HealthCheckItem {
            level: "ok".into(),
            label: "GeoIP & ASN".into(),
            detail: format!("City GeoIP + ASN filter active{ver_str}{ai_suffix}"),
        }),
        (true, false) => {
            warn_count += 1;
            checks.push(HealthCheckItem {
                level: "warn".into(),
                label: "GeoIP & ASN".into(),
                detail: format!(
                    "GeoIP loaded{ver_str}, but ASN database not loaded (cloud datacenter filter inactive){ai_suffix}"
                ),
            });
        }
        (false, _) => {
            warn_count += 1;
            checks.push(HealthCheckItem {
                level: "warn".into(),
                label: "GeoIP & ASN".into(),
                detail: format!("No GeoIP database configured on hub{ai_suffix}"),
            });
        }
    }

    // 3. Capture coverage (d.js HTML probe + activity)
    if sites.is_empty() {
        warn_count += 1;
        checks.push(HealthCheckItem {
            level: "warn".into(),
            label: "Site coverage".into(),
            detail: "No sites configured on this hub".into(),
        });
    } else if !misconfigured_djs_sites.is_empty() {
        warn_count += 1;
        checks.push(HealthCheckItem {
            level: "warn".into(),
            label: "Site coverage".into(),
            detail: format!(
                "{sites_with_djs_installed}/{} with d.js · data-site mismatch: {}",
                sites.len(),
                misconfigured_djs_sites.join(", ")
            ),
        });
    } else if !log_only_sites.is_empty() || !quiet_sites.is_empty() {
        let mut parts = vec![format!(
            "{sites_with_djs_installed}/{} sites have d.js",
            sites.len()
        )];
        if !log_only_sites.is_empty() {
            parts.push(format!("log-only: {}", log_only_sites.join(", ")));
        }
        if !quiet_sites.is_empty() {
            parts.push(format!("quiet: {}", quiet_sites.join(", ")));
        }
        checks.push(HealthCheckItem {
            level: "ok".into(),
            label: "Site coverage".into(),
            detail: parts.join(" · "),
        });
    } else {
        checks.push(HealthCheckItem {
            level: "ok".into(),
            label: "Site coverage".into(),
            detail: format!("All {} sites have d.js verified and active", sites.len()),
        });
    }

    // 4. 5xx errors in last 24h
    if !err_5xx_sites.is_empty() {
        warn_count += 1;
        checks.push(HealthCheckItem {
            level: "warn".into(),
            label: "Server errors (24h)".into(),
            detail: format!("Elevated 5xx rate on {}", err_5xx_sites.join(", ")),
        });
    } else {
        checks.push(HealthCheckItem {
            level: "ok".into(),
            label: "Server errors (24h)".into(),
            detail: "No elevated 5xx error spikes across properties".into(),
        });
    }

    // 5. Storage & retention
    let db_size = std::fs::metadata(&state.config.server.db_path)
        .map(|m| format_bytes_human(m.len()))
        .unwrap_or_else(|_| "in-memory".into());
    checks.push(HealthCheckItem {
        level: "ok".into(),
        label: "Storage".into(),
        detail: format!(
            "SQLite {} · {}d raw retention",
            db_size, state.config.server.retention_days
        ),
    });

    let (overall_status_class, overall_status_label) = if err_count > 0 {
        (
            "err".to_string(),
            if err_count == 1 {
                "1 issue".to_string()
            } else {
                format!("{err_count} issues")
            },
        )
    } else if warn_count > 0 {
        (
            "warn".to_string(),
            if warn_count == 1 {
                "1 notice".to_string()
            } else {
                format!("{warn_count} notices")
            },
        )
    } else {
        ("ok".to_string(), "All systems healthy".to_string())
    };

    let has_auth = state.has_dashboard_auth();
    let total_sites = sites.len();
    let total_requests = total_unverified + total_automated;
    let tmpl = OverviewTemplate {
        sites,
        hours,
        has_auth,
        hub_version,
        total_live,
        sites_with_js: sites_with_visits,
        total_sites,
        total_pv,
        pv_delta: format_delta(total_pv, prev_pv),
        total_uv,
        uv_delta: format_delta(total_uv, prev_uv),
        total_ai_ref,
        ai_ref_delta: format_delta(total_ai_ref, prev_ai_ref),
        total_ai_crawl,
        ai_crawl_delta: format_delta(total_ai_crawl, prev_ai_crawl),
        total_requests,
        total_unverified,
        total_automated,
        req_delta: format_delta(total_requests, prev_requests),
        cards,
        agents: agents_view,
        checks,
        overall_status_class,
        overall_status_label,
    };

    match tmpl.render() {
        Ok(html) => finish_html_response(&state, &headers, query_token.as_deref(), html),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn handle_dashboard(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<DashboardQuery>,
) -> Response {
    if !authorize_dashboard(&state, &headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Html(render_login_html(&state, None)),
        )
            .into_response();
    }

    let hours = q.hours.unwrap_or(24).clamp(1, 24 * 365);

    // Cross-property overview when no site is selected or site=all
    let requested_site = q.site.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if requested_site.is_none() || requested_site == Some("all") {
        return render_overview(state, headers, hours, q.token).await;
    }

    let sites = state.catalog.site_ids();
    let site_id = q
        .site
        .filter(|s| state.catalog.has_site(s))
        .unwrap_or_else(|| {
            sites
                .first()
                .cloned()
                .unwrap_or_else(|| "default".to_string())
        });
    let explicit_activity = q.activity.as_deref().map(|a| match a {
        "all" => "all".to_string(),
        "requests" | "bots" => "requests".to_string(),
        _ => "visits".to_string(),
    });
    let recent_page = q.rpage.unwrap_or(1).clamp(1, 500);
    const RECENT_PAGE_SIZE: usize = 10;
    let filter = ReportFilter {
        page: q.page.filter(|s| !s.trim().is_empty()),
        referrer: q.ref_host.filter(|s| !s.trim().is_empty()),
        country: q.country.filter(|s| !s.trim().is_empty()),
        city: q.city.filter(|s| !s.trim().is_empty()),
        browser: q.browser.filter(|s| !s.trim().is_empty()),
        os: q.os.filter(|s| !s.trim().is_empty()),
        device: q.device.filter(|s| !s.trim().is_empty()),
        verified_only: false,
    };
    let mut active_filters: Vec<(String, String)> = Vec::new();
    if let Some(ref p) = filter.page {
        active_filters.push(("page".into(), p.clone()));
    }
    if let Some(ref r) = filter.referrer {
        active_filters.push(("referrer".into(), r.clone()));
    }
    if let Some(ref c) = filter.country {
        active_filters.push(("country".into(), c.clone()));
    }
    if let Some(ref c) = filter.city {
        active_filters.push(("city".into(), c.clone()));
    }
    if let Some(ref b) = filter.browser {
        active_filters.push(("browser".into(), b.clone()));
    }
    if let Some(ref o) = filter.os {
        active_filters.push(("os".into(), o.clone()));
    }
    if let Some(ref d) = filter.device {
        active_filters.push(("device".into(), d.clone()));
    }

    let to_ts = Utc::now().timestamp();
    let from_ts = to_ts - hours * 3600;

    let probe_has_djs = state
        .script_probes
        .read()
        .ok()
        .and_then(|g| g.get(&site_id).map(|p| p.installed && p.matched_site))
        .unwrap_or(false);

    let site_goals = state
        .catalog
        .site_by_id(&site_id)
        .map(|s| s.goals)
        .unwrap_or_default();
    let store = state.store.clone();
    let q_site = site_id.clone();
    let q_explicit_activity = explicit_activity.clone();
    let q_filter = filter.clone();
    let fetched = tokio::task::spawn_blocking(move || {
        let conn = store.read_conn()?;
        let has_js = site_has_browser_data(&conn, &q_site, from_ts, to_ts)?;
        let is_log_only = !has_js && !probe_has_djs;
        let mut effective_filter = q_filter;
        effective_filter.verified_only = !is_log_only;
        let mut report =
            query_site_report_filtered(&conn, &q_site, from_ts, to_ts, 20, &effective_filter)?;
        if !site_goals.is_empty() {
            report.goals = query_goals(
                &conn,
                &q_site,
                &site_goals,
                report.overview.from_ts,
                report.overview.to_ts,
                &effective_filter,
                report.overview.unique_visitors,
            )?;
        }
        let activity_filter = q_explicit_activity.unwrap_or_else(|| {
            if is_log_only {
                "requests".to_string()
            } else {
                "visits".to_string()
            }
        });
        let kind_param = match activity_filter.as_str() {
            "all" => None,
            other => Some(other),
        };
        let offset = (recent_page - 1) * RECENT_PAGE_SIZE;
        let mut recent =
            query_recent_events_page(&conn, &q_site, kind_param, RECENT_PAGE_SIZE + 1, offset)?;
        let has_next = recent.len() > RECENT_PAGE_SIZE;
        recent.truncate(RECENT_PAGE_SIZE);
        Ok::<_, derecho_core::storage::StorageError>((
            report,
            recent,
            has_next,
            is_log_only,
            activity_filter,
        ))
    })
    .await;

    let (report, recent_events, recent_has_next, is_log_only, activity_filter) = match fetched {
        Ok(Ok(tuple)) => tuple,
        Ok(Err(e)) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let server_requests = report.overview.server_requests();
    let unverified_requests = report.overview.server_only_views;
    let automated_requests = report.overview.bot_hits;
    let (pv_delta, uv_delta, ai_ref_delta, ai_crawl_delta, req_delta) = match report.previous {
        Some(ref prev) => (
            format_delta(report.overview.pageviews, prev.pageviews),
            format_delta(report.overview.unique_visitors, prev.unique_visitors),
            format_delta(report.overview.ai_referral_views, prev.ai_referral_views),
            format_delta(report.overview.ai_crawler_hits, prev.ai_crawler_hits),
            format_delta(server_requests, prev.server_requests()),
        ),
        None => (None, None, None, None, None),
    };

    let max_pageviews = report
        .top_pages
        .iter()
        .map(|p| p.pageviews)
        .max()
        .unwrap_or(1)
        .max(1);
    let timeseries_json = serde_json::to_string(&report.timeseries).unwrap_or_else(|_| "[]".into());
    let has_auth = state.has_dashboard_auth();

    let tmpl = DashboardTemplate {
        site_id,
        sites,
        hours,
        is_log_only,
        activity_filter,
        recent_page,
        recent_has_next,
        filter,
        active_filters,
        pv_delta,
        uv_delta,
        ai_ref_delta,
        ai_crawl_delta,
        server_requests,
        unverified_requests,
        automated_requests,
        req_delta,
        has_auth,
        report,
        recent_events,
        max_pageviews,
        timeseries_json,
    };

    match tmpl.render() {
        Ok(html) => finish_html_response(&state, &headers, q.token.as_deref(), html),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

fn serve_embedded_asset(path: &str) -> Response {
    match Assets::get(path) {
        Some(file) => {
            let mime = if path.ends_with(".webmanifest") {
                "application/manifest+json".to_string()
            } else {
                mime_guess::from_path(path)
                    .first_or_octet_stream()
                    .as_ref()
                    .to_string()
            };
            (
                StatusCode::OK,
                [
                    (header::CONTENT_TYPE, mime),
                    (header::CACHE_CONTROL, "public, max-age=3600".to_string()),
                ],
                file.data.into_owned(),
            )
                .into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

pub async fn handle_asset(Path(path): Path<String>) -> Response {
    serve_embedded_asset(&path)
}

pub async fn handle_favicon_ico() -> Response {
    serve_embedded_asset("favicon.ico")
}

pub async fn handle_apple_touch_icon() -> Response {
    serve_embedded_asset("apple-touch-icon.png")
}

pub async fn handle_manifest() -> Response {
    serve_embedded_asset("manifest.webmanifest")
}

#[derive(Debug, Deserialize)]
pub struct SettingsQuery {
    pub site: Option<String>,
    pub token: Option<String>,
}

#[derive(Debug, Clone)]
struct SettingsWebhookView {
    db_id: Option<i64>,
    source: String,
    masked_url: String,
    format_label: String,
    events_csv: String,
    sites_csv: String,
    signing_label: String,
}

#[derive(Debug, Clone)]
struct SettingsGoalView {
    name: String,
    rule: String,
    is_db: bool,
}

#[derive(Debug, Clone)]
struct SettingsSiteView {
    site_id: String,
    source: String,
    is_db: bool,
    domains_csv: String,
    probe_label: String,
    goals: Vec<SettingsGoalView>,
    first_party_snippet: String,
    hub_snippet: String,
}

#[derive(Template)]
#[template(path = "settings.html")]
struct SettingsTemplate {
    sites: Vec<String>,
    selected_site: Option<String>,
    has_auth: bool,
    auth_summary: String,
    password_toml_owned: bool,
    hub_version: String,
    mode_label: String,
    agent_token_count: usize,
    retention_days: u32,
    dedup_window_secs: i64,
    trusted_proxies_summary: String,
    geoip_summary: String,
    auto_update_geoip: bool,
    ai_ranges_summary: String,
    db_path: String,
    hub_origin: String,
    webhooks: Vec<SettingsWebhookView>,
    site_items: Vec<SettingsSiteView>,
}

pub(crate) fn mask_webhook_url(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(u) => {
            let host = u.host_str().unwrap_or("webhook");
            let segs: Vec<&str> = u.path().split('/').filter(|s| !s.is_empty()).collect();
            if segs.len() >= 3 && (host == "discord.com" || host.ends_with(".discord.com")) {
                format!("{host}/{}/{}/••••", segs[0], segs[1])
            } else if segs.is_empty() {
                host.to_string()
            } else if segs.len() == 1 {
                format!("{host}/••••")
            } else {
                format!("{host}/{}/••••", segs[0])
            }
        }
        Err(_) => "configured webhook".to_string(),
    }
}

pub async fn handle_settings(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<SettingsQuery>,
) -> Response {
    if !authorize_dashboard(&state, &headers, q.token.as_deref()) {
        return (
            StatusCode::UNAUTHORIZED,
            Html(render_login_html(&state, None)),
        )
            .into_response();
    }

    let hub_origin = infer_origin(&headers);

    let catalog_sites = state.catalog.sites();
    let sites: Vec<String> = catalog_sites.iter().map(|s| s.id.clone()).collect();
    let has_auth = state.has_dashboard_auth();
    let mode_label = match state.config.mode {
        derecho_core::config::Mode::Standalone => "standalone",
        derecho_core::config::Mode::Server => "server",
        derecho_core::config::Mode::Agent => "agent",
    }
    .to_string();

    let trusted_proxies_summary = if state.config.server.trusted_proxies.is_empty() {
        "loopback only".to_string()
    } else {
        state.config.server.trusted_proxies.join(", ")
    };

    let (geo_loaded, has_asn, geo_ver) = state.geo.status();
    let geoip_summary = match (geo_loaded, has_asn) {
        (true, true) => match geo_ver {
            Some(v) => format!("City + ASN active ({v})"),
            None => "City + ASN active".to_string(),
        },
        (true, false) => match geo_ver {
            Some(v) => format!("City active, no ASN ({v})"),
            None => "City active (no ASN)".to_string(),
        },
        (false, _) => "Not configured".to_string(),
    };

    let (ai_feeds, ai_cidrs, _ai_ts) = derecho_core::botip::dynamic_bot_ip_stats();
    let ai_ranges_summary = if ai_feeds > 0 {
        format!("{ai_cidrs} CIDRs ({ai_feeds} live feeds)")
    } else {
        "Compiled fallback ranges".to_string()
    };

    let webhooks = state
        .catalog
        .webhooks()
        .into_iter()
        .map(|wh| {
            let is_discord = wh.url.contains("discord.com/api/webhooks/")
                || wh.url.contains("discordapp.com/api/webhooks/");
            let events_csv = if wh.events.is_empty() {
                "none".to_string()
            } else if wh.events.iter().any(|e| e == "*") {
                "all".to_string()
            } else {
                wh.events.join(", ")
            };
            let sites_csv = if wh.sites.is_empty() {
                "all sites".to_string()
            } else {
                wh.sites.join(", ")
            };
            let signing_label = if is_discord {
                "Discord token".to_string()
            } else if wh.has_secret {
                "HMAC-SHA256".to_string()
            } else {
                "Unsigned".to_string()
            };
            SettingsWebhookView {
                db_id: wh.id,
                source: match wh.source {
                    derecho_core::catalog::ConfigSource::Toml => "toml",
                    derecho_core::catalog::ConfigSource::Db => "db",
                }
                .to_string(),
                masked_url: mask_webhook_url(&wh.url),
                format_label: if is_discord { "Discord" } else { "JSON" }.to_string(),
                events_csv,
                sites_csv,
                signing_label,
            }
        })
        .collect();

    let probes = state
        .script_probes
        .read()
        .map(|g| g.clone())
        .unwrap_or_default();

    let site_items = catalog_sites
        .into_iter()
        .map(|site| {
            let probe_label = match probes.get(&site.id) {
                Some(p) if p.installed && p.matched_site => "d.js verified".to_string(),
                Some(p) if p.installed => "data-site mismatch".to_string(),
                Some(p) if p.error.is_some() => "probe error".to_string(),
                Some(_) => "logs only".to_string(),
                None => "unchecked".to_string(),
            };
            let goals = site
                .goals
                .iter()
                .map(|g| {
                    let rule = match (&g.event, &g.path) {
                        (Some(ev), _) => format!("event = \"{ev}\""),
                        (None, Some(pp)) => format!("path = \"{pp}\""),
                        (None, None) => "unconfigured".to_string(),
                    };
                    SettingsGoalView {
                        name: g.name.clone(),
                        rule,
                        is_db: g.source == derecho_core::catalog::ConfigSource::Db,
                    }
                })
                .collect();
            let first_party_snippet = format!(
                "<script defer src=\"/_d.js\" data-site=\"{}\"></script>",
                site.id
            );
            let hub_snippet = format!(
                "<script defer src=\"{hub_origin}/d.js\" data-site=\"{}\"></script>",
                site.id
            );
            let is_db = site.source == derecho_core::catalog::ConfigSource::Db;
            SettingsSiteView {
                site_id: site.id.clone(),
                source: if is_db { "db" } else { "toml" }.to_string(),
                is_db,
                domains_csv: if site.domains.is_empty() {
                    "—".to_string()
                } else {
                    site.domains.join(", ")
                },
                probe_label,
                goals,
                first_party_snippet,
                hub_snippet,
            }
        })
        .collect();

    let password_toml_owned = state.password_store.is_toml_owned();
    let has_pw = state.password_store.effective_hash().is_some();
    let has_tok = !state.config.server.admin_token.is_empty();
    let auth_summary = match (has_pw, password_toml_owned, has_tok) {
        (true, true, true) => "Password (TOML) + Admin token".to_string(),
        (true, true, false) => "Password (TOML)".to_string(),
        (true, false, true) => "Password (DB) + Admin token".to_string(),
        (true, false, false) => "Password (DB)".to_string(),
        (false, _, true) => "Admin token enabled".to_string(),
        (false, _, false) => "Open (no auth)".to_string(),
    };

    let tmpl = SettingsTemplate {
        sites,
        selected_site: q.site,
        has_auth,
        auth_summary,
        password_toml_owned,
        hub_version: env!("CARGO_PKG_VERSION").to_string(),
        mode_label,
        agent_token_count: state.config.server.agent_tokens.len(),
        retention_days: state.config.server.retention_days,
        dedup_window_secs: state.config.server.dedup_window_secs,
        trusted_proxies_summary,
        geoip_summary,
        auto_update_geoip: state.config.server.auto_update_geoip,
        ai_ranges_summary,
        db_path: state.config.server.db_path.display().to_string(),
        hub_origin,
        webhooks,
        site_items,
    };

    match tmpl.render() {
        Ok(html) => finish_html_response(&state, &headers, q.token.as_deref(), html),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_discord_and_generic_webhook_urls() {
        assert_eq!(
            mask_webhook_url("https://discord.com/api/webhooks/123456789/super_secret_token"),
            "discord.com/api/webhooks/••••"
        );
        assert_eq!(
            mask_webhook_url("https://hooks.example.com/v1/secret-hook-id"),
            "hooks.example.com/v1/••••"
        );
        assert_eq!(
            mask_webhook_url("https://ntfy.sh/my-secret-topic"),
            "ntfy.sh/••••"
        );
    }
}
