pub mod api;
pub mod ingest;
pub mod mcp;
pub mod probe;
pub mod ui;
pub mod webhooks;

use axum::Router;
use axum::http::Method;
use axum::routing::{delete, get, post};
use derecho_core::auth::{LoginRateLimiter, PasswordStore, derive_session_key};
use derecho_core::catalog::RuntimeCatalog;
use derecho_core::config::Config;
use derecho_core::geo::GeoIpHolder;
use derecho_core::hash::DailySaltStore;
use derecho_core::storage::SqliteStore;
use std::net::SocketAddr;
use std::sync::Arc;
use tower_http::cors::{Any, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub catalog: RuntimeCatalog,
    pub store: Arc<SqliteStore>,
    pub salts: Arc<DailySaltStore>,
    pub geo: GeoIpHolder,
    pub script_probes: probe::ScriptProbeStore,
    pub webhooks: webhooks::WebhookDispatcher,
    pub login_limiter: Arc<LoginRateLimiter>,
    pub password_store: Arc<PasswordStore>,
}

impl AppState {
    pub fn has_dashboard_auth(&self) -> bool {
        !self.config.server.admin_token.is_empty() || self.password_store.effective_hash().is_some()
    }

    pub fn session_key(&self) -> [u8; 32] {
        let pw_hash = self.password_store.effective_hash().unwrap_or_default();
        derive_session_key(&self.config.server.admin_token, &pw_hash)
    }
}

pub fn build_router(state: AppState) -> Router {
    let public_cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers(Any);

    let beacon_limiter = Arc::new(ingest::BeaconRateLimiter::default());
    let public_ingest = Router::new()
        .route("/api/event", post(ingest::handle_js_event))
        .route("/d", post(ingest::handle_js_event))
        .route("/_d", post(ingest::handle_js_event))
        .route("/t.gif", get(ingest::handle_pixel))
        .route("/d.js", get(ingest::handle_script))
        .route("/_d.js", get(ingest::handle_script))
        .layer(axum::Extension(beacon_limiter))
        .layer(RequestBodyLimitLayer::new(8 * 1024))
        .layer(public_cors);

    let batch_dedup = Arc::new(ingest::BatchIdDeduper::default());
    let agent_ingest = Router::new()
        .route("/ingest/v1/salt", get(ingest::handle_get_salt))
        .route("/ingest/v1/bot-ips", get(ingest::handle_get_bot_ips))
        .route("/ingest/v1/catalog", get(ingest::handle_get_catalog))
        .route("/ingest/v1/sites", get(ingest::handle_get_sites))
        .route("/ingest/v1/batch", post(ingest::handle_batch))
        .layer(axum::Extension(batch_dedup))
        .layer(RequestBodyLimitLayer::new(4 * 1024 * 1024));

    let api_routes = Router::new()
        .route("/healthz", get(api::handle_healthz))
        .route("/api/v1/stats/report", get(api::handle_report))
        .route("/api/v1/stats/recent", get(api::handle_recent))
        .route("/api/v1/stats/sites", get(api::handle_sites))
        .route("/api/v1/agents", get(api::handle_agents))
        .route("/api/v1/flush", post(api::handle_flush))
        .route("/api/v1/probe", post(probe::handle_probe))
        .route("/api/v1/webhooks/test", post(webhooks::handle_webhook_test))
        .route("/api/v1/sites", post(api::handle_upsert_site))
        .route("/api/v1/sites/{id}", delete(api::handle_delete_site))
        .route("/api/v1/sites/{id}/goals", post(api::handle_upsert_goal))
        .route(
            "/api/v1/sites/{id}/goals/{name}",
            delete(api::handle_delete_goal),
        )
        .route("/api/v1/webhooks", post(api::handle_add_webhook))
        .route("/api/v1/webhooks/{id}", delete(api::handle_delete_webhook))
        .route("/api/v1/password", post(api::handle_set_password))
        .route(
            "/api/v1/password/link",
            post(api::handle_create_password_link),
        )
        .route("/metrics", get(api::handle_metrics))
        .route("/mcp", post(mcp::handle_mcp))
        .layer(RequestBodyLimitLayer::new(64 * 1024));

    let ui_routes = Router::new()
        .route("/", get(ui::handle_dashboard))
        .route("/sites/{site_id}/{slice}", get(ui::handle_slice))
        .route("/login", post(ui::handle_login))
        .route(
            "/setup-password",
            get(ui::handle_setup_password_get).post(ui::handle_setup_password_post),
        )
        .route("/settings", get(ui::handle_settings))
        .route("/logout", get(ui::handle_logout))
        .route("/favicon.ico", get(ui::handle_favicon_ico))
        .route("/apple-touch-icon.png", get(ui::handle_apple_touch_icon))
        .route("/manifest.webmanifest", get(ui::handle_manifest))
        .route("/assets/{*path}", get(ui::handle_asset))
        .layer(RequestBodyLimitLayer::new(16 * 1024));

    Router::new()
        .merge(public_ingest)
        .merge(agent_ingest)
        .merge(api_routes)
        .merge(ui_routes)
        .with_state(state)
}

pub async fn serve_listener(
    listener: tokio::net::TcpListener,
    state: AppState,
) -> anyhow::Result<()> {
    let app = build_router(state.clone());
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;
    state.store.writer().flush_blocking();
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received, flushing pending events");
}
