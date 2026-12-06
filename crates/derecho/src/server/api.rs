use crate::server::AppState;
use crate::server::ui::authorize_dashboard;
use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use derecho_core::catalog::CatalogError;
use derecho_core::storage::query::{
    ReportFilter, query_agents, query_fleet_summary, query_goals, query_recent_events_filtered,
    query_site_report,
};
use serde::{Deserialize, Serialize};

pub fn authorize_admin(state: &AppState, headers: &HeaderMap) -> bool {
    if !state.has_dashboard_auth() {
        return true;
    }
    if state.config.server.admin_token.is_empty() {
        return false;
    }
    let Some(auth) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    else {
        return false;
    };
    auth.strip_prefix("Bearer ").is_some_and(|t| {
        derecho_core::auth::constant_time_eq(
            t.as_bytes(),
            state.config.server.admin_token.as_bytes(),
        )
    })
}

#[derive(Serialize)]
struct HealthResp {
    status: &'static str,
    version: &'static str,
}

pub async fn handle_healthz() -> impl IntoResponse {
    Json(HealthResp {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

#[derive(Debug, Deserialize)]
pub struct ReportQuery {
    pub site: Option<String>,
    pub hours: Option<i64>,
    pub limit: Option<usize>,
}

pub async fn handle_report(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<ReportQuery>,
) -> Response {
    if !authorize_admin(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let site_id = q.site.unwrap_or_else(|| {
        state
            .catalog
            .site_ids()
            .into_iter()
            .next()
            .unwrap_or_else(|| "default".to_string())
    });
    let hours = q.hours.unwrap_or(24).clamp(1, 24 * 365);
    let limit = q.limit.unwrap_or(20).clamp(1, 200);
    let to_ts = Utc::now().timestamp();
    let from_ts = to_ts - hours * 3600;

    let site_goals = state
        .catalog
        .site_by_id(&site_id)
        .map(|s| s.goals)
        .unwrap_or_default();
    let store = state.store.clone();
    match tokio::task::spawn_blocking(move || {
        let conn = store.read_conn()?;
        let mut report = query_site_report(&conn, &site_id, from_ts, to_ts, limit)?;
        if !site_goals.is_empty() {
            report.goals = query_goals(
                &conn,
                &site_id,
                &site_goals,
                report.overview.from_ts,
                report.overview.to_ts,
                &ReportFilter::default(),
                report.overview.unique_visitors,
            )?;
        }
        Ok::<_, derecho_core::storage::StorageError>(report)
    })
    .await
    {
        Ok(Ok(report)) => Json(report).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct RecentQuery {
    pub site: Option<String>,
    pub kind: Option<String>,
    pub limit: Option<usize>,
}

pub async fn handle_recent(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<RecentQuery>,
) -> Response {
    if !authorize_admin(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let site_id = q.site.unwrap_or_else(|| {
        state
            .catalog
            .site_ids()
            .into_iter()
            .next()
            .unwrap_or_else(|| "default".to_string())
    });
    let limit = q.limit.unwrap_or(50).clamp(1, 500);
    let kind = q.kind;
    let store = state.store.clone();
    match tokio::task::spawn_blocking(move || {
        let conn = store.read_conn()?;
        Ok::<_, derecho_core::storage::StorageError>(query_recent_events_filtered(
            &conn,
            &site_id,
            kind.as_deref(),
            limit,
        )?)
    })
    .await
    {
        Ok(Ok(rows)) => Json(rows).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct SitesQuery {
    pub hours: Option<i64>,
}

pub async fn handle_sites(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(q): Query<SitesQuery>,
) -> Response {
    if !authorize_admin(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let hours = q.hours.unwrap_or(24).clamp(1, 24 * 365);
    let to_ts = Utc::now().timestamp();
    let from_ts = to_ts - hours * 3600;
    let site_ids = state.catalog.site_ids();
    let store = state.store.clone();
    match tokio::task::spawn_blocking(move || {
        let conn = store.read_conn()?;
        Ok::<_, derecho_core::storage::StorageError>(query_fleet_summary(
            &conn, &site_ids, from_ts, to_ts,
        )?)
    })
    .await
    {
        Ok(Ok(rows)) => Json(rows).into_response(),
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn handle_agents(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !authorize_admin(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let conn = match state.store.read_conn() {
        Ok(c) => c,
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };
    match query_agents(&conn) {
        Ok(agents) => Json(agents).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn handle_flush(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !authorize_admin(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let store = state.store.clone();
    let _ = tokio::task::spawn_blocking(move || store.writer().flush_blocking()).await;
    StatusCode::NO_CONTENT.into_response()
}

pub async fn handle_metrics(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if !authorize_admin(&state, &headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let site_ids = state.catalog.site_ids();
    let store = state.store.clone();
    let res = tokio::task::spawn_blocking(move || {
        let conn = store.read_conn()?;
        let to_ts = Utc::now().timestamp();
        let from_ts = to_ts - 86_400;
        let fleet = query_fleet_summary(&conn, &site_ids, from_ts, to_ts)?;
        let agents = query_agents(&conn)?;
        Ok::<_, derecho_core::storage::StorageError>((fleet, agents))
    })
    .await;

    let (fleet, agents) = match res {
        Ok(Ok(pair)) => pair,
        Ok(Err(e)) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(e) => return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    };

    let mut out = String::from(
        "# HELP derecho_up 1 if derecho server is running.\n# TYPE derecho_up gauge\nderecho_up 1\n",
    );
    out.push_str("# HELP derecho_agents_connected Number of registered derecho agents.\n# TYPE derecho_agents_connected gauge\n");
    out.push_str(&format!("derecho_agents_connected {}\n", agents.len()));

    out.push_str("# HELP derecho_agent_spool_depth Pending events in agent local spool.\n# TYPE derecho_agent_spool_depth gauge\n");
    for a in &agents {
        let id = escape_prom_label(&a.agent_id);
        out.push_str(&format!(
            "derecho_agent_spool_depth{{agent_id=\"{id}\"}} {}\n",
            a.spool_depth
        ));
    }

    out.push_str("# HELP derecho_site_pageviews_24h Human pageviews in last 24h.\n# TYPE derecho_site_pageviews_24h gauge\n");
    for s in &fleet {
        let id = escape_prom_label(&s.site_id);
        out.push_str(&format!(
            "derecho_site_pageviews_24h{{site_id=\"{id}\"}} {}\n",
            s.pageviews
        ));
    }

    out.push_str("# HELP derecho_site_ai_crawlers_24h AI crawler hits in last 24h.\n# TYPE derecho_site_ai_crawlers_24h gauge\n");
    for s in &fleet {
        let id = escape_prom_label(&s.site_id);
        out.push_str(&format!(
            "derecho_site_ai_crawlers_24h{{site_id=\"{id}\"}} {}\n",
            s.ai_crawler_hits
        ));
    }

    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            "text/plain; version=0.0.4; charset=utf-8",
        )],
        out,
    )
        .into_response()
}

fn catalog_err_response(err: CatalogError) -> Response {
    let status = match &err {
        CatalogError::Conflict(_) => StatusCode::CONFLICT,
        CatalogError::NotFound(_) => StatusCode::NOT_FOUND,
        CatalogError::Validation(_) => StatusCode::BAD_REQUEST,
        CatalogError::Storage(_) | CatalogError::Sqlite(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(serde_json::json!({ "error": err.to_string() })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub struct UpsertSiteBody {
    pub id: String,
    pub domains: Vec<String>,
    pub ignore_paths: Option<Vec<String>>,
}

pub async fn handle_upsert_site(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<UpsertSiteBody>,
) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let catalog = state.catalog.clone();
    match tokio::task::spawn_blocking(move || {
        catalog.upsert_site(&body.id, body.domains, body.ignore_paths)
    })
    .await
    {
        Ok(Ok(site)) => (StatusCode::OK, Json(site)).into_response(),
        Ok(Err(e)) => catalog_err_response(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn handle_delete_site(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let catalog = state.catalog.clone();
    match tokio::task::spawn_blocking(move || catalog.delete_site(&id)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => catalog_err_response(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct UpsertGoalBody {
    pub name: String,
    pub event: Option<String>,
    pub path: Option<String>,
}

pub async fn handle_upsert_goal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(site_id): Path<String>,
    Json(body): Json<UpsertGoalBody>,
) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let catalog = state.catalog.clone();
    match tokio::task::spawn_blocking(move || {
        catalog.upsert_goal(&site_id, &body.name, body.event, body.path)
    })
    .await
    {
        Ok(Ok(goal)) => (StatusCode::OK, Json(goal)).into_response(),
        Ok(Err(e)) => catalog_err_response(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn handle_delete_goal(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((site_id, name)): Path<(String, String)>,
) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let catalog = state.catalog.clone();
    match tokio::task::spawn_blocking(move || catalog.delete_goal(&site_id, &name)).await {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => catalog_err_response(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct AddWebhookBody {
    pub url: String,
    pub secret: Option<String>,
    #[serde(default)]
    pub events: Vec<String>,
    #[serde(default)]
    pub sites: Vec<String>,
}

pub async fn handle_add_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<AddWebhookBody>,
) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let catalog = state.catalog.clone();
    let webhooks = state.webhooks.clone();
    match tokio::task::spawn_blocking(move || {
        let res = catalog.add_webhook(&body.url, body.secret, body.events, body.sites);
        if res.is_ok() {
            webhooks.reload_from_catalog(&catalog);
        }
        res
    })
    .await
    {
        Ok(Ok(wh)) => (StatusCode::CREATED, Json(wh)).into_response(),
        Ok(Err(e)) => catalog_err_response(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

pub async fn handle_delete_webhook(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<i64>,
) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let catalog = state.catalog.clone();
    let webhooks = state.webhooks.clone();
    match tokio::task::spawn_blocking(move || {
        let res = catalog.delete_webhook(id);
        if res.is_ok() {
            webhooks.reload_from_catalog(&catalog);
        }
        res
    })
    .await
    {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(e)) => catalog_err_response(e),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Debug, Deserialize)]
pub struct SetPasswordBody {
    pub new_password: String,
}

pub async fn handle_set_password(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(body): Json<SetPasswordBody>,
) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if state.password_store.is_toml_owned() {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "admin_password_hash is managed by server.toml (read-only at runtime)"
            })),
        )
            .into_response();
    }
    if body.new_password.len() < 8 {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "error": "password must be at least 8 characters"
            })),
        )
            .into_response();
    }
    let pw = body.new_password;
    let hash =
        match tokio::task::spawn_blocking(move || derecho_core::auth::hash_password(&pw)).await {
            Ok(Ok(h)) => h,
            Ok(Err(e)) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": e })),
                )
                    .into_response();
            }
            Err(e) => {
                return (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response();
            }
        };

    let store = state.store.clone();
    let hash_for_db = hash.clone();
    match tokio::task::spawn_blocking(move || {
        store.set_kv_setting(derecho_core::auth::KV_ADMIN_PASSWORD_HASH, &hash_for_db)
    })
    .await
    {
        Ok(Ok(())) => {
            state.password_store.set_db_hash(hash);
            let cookie = crate::server::ui::build_session_cookie(&state, &headers);
            (
                StatusCode::OK,
                [(header::SET_COOKIE, cookie)],
                Json(serde_json::json!({ "ok": true, "source": "db" })),
            )
                .into_response()
        }
        Ok(Err(e)) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

#[derive(Debug, Default, Deserialize)]
pub struct CreatePasswordLinkBody {
    pub ttl_secs: Option<u64>,
}

pub async fn handle_create_password_link(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Option<Json<CreatePasswordLinkBody>>,
) -> Response {
    if !authorize_dashboard(&state, &headers, None) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let ttl_secs = body
        .and_then(|Json(b)| b.ttl_secs)
        .unwrap_or(120)
        .clamp(30, 600);
    match state
        .password_store
        .create_setup_code(std::time::Duration::from_secs(ttl_secs))
    {
        Ok(code) => {
            let origin = crate::server::ui::infer_origin(&headers);
            let url = format!("{origin}/setup-password?code={code}");
            (
                StatusCode::OK,
                Json(serde_json::json!({
                    "url": url,
                    "expires_in_secs": ttl_secs,
                    "single_use": true
                })),
            )
                .into_response()
        }
        Err(msg) => (
            StatusCode::CONFLICT,
            Json(serde_json::json!({ "error": msg })),
        )
            .into_response(),
    }
}

fn escape_prom_label(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}
