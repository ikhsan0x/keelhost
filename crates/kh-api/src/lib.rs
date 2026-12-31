//! HTTP API: Axum routes, auth, sessions and the OpenAPI document.
//! This is the only crate allowed to depend on HTTP server crates
//! (`cargo xtask lint-arch` enforces it).

mod access;
mod account;
mod app_edit;
mod apps;
mod assistant;
mod auth;
mod backups;
mod challenges;
mod credentials;
mod databases;
mod disk;
mod docs;
mod error;
mod files;
mod firewall;
mod git_access;
mod jobs;
mod mcp;
mod monitoring;
mod passkeys;
mod public_api;
mod push;
mod runtime;
mod schedules;
mod security;
mod session;
mod settings;
mod setup;
mod ssh_guard;
mod state;
mod templates;
mod throttle;
mod tokens;
mod uploads;
mod web_protection;

use std::future::Future;

use axum::extract::DefaultBodyLimit;
use axum::http::HeaderValue;
use axum::routing::any;
use axum::{Json, Router, middleware};
use serde::Serialize;
use tower_http::services::{ServeDir, ServeFile};
use utoipa::{OpenApi, ToSchema};
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

pub use error::{ApiError, ApiResult, ErrorBody};
pub use public_api::{PUBLIC_PORT, public_router, serve_public};
pub use session::{COOKIE_NAME, IDLE_SECS, STEP_UP_SECS};
pub use state::{ApiConfig, AppState, Clock, Inner};

#[derive(Debug, Serialize, ToSchema)]
pub struct Health {
    pub status: &'static str,
    pub version: &'static str,
}

#[utoipa::path(get, path = "/api/healthz", tag = "system", responses((status = 200, body = Health)))]
async fn healthz() -> Json<Health> {
    Json(Health {
        status: "ok",
        version: env!("CARGO_PKG_VERSION"),
    })
}

#[derive(OpenApi)]
#[openapi(
    info(title = "Keelhost panel API", description = "What the Keelhost web UI uses, and scripts with an API token."),
    tags(
        (name = "auth", description = "Setup, login, step-up and recovery"),
        (name = "account", description = "Passkeys, authenticator, password and sessions"),
        (name = "tokens", description = "API tokens for scripts"),
        (name = "apps", description = "Apps, deploys and environment"),
        (name = "files", description = "Files in an app's volume"),
        (name = "databases", description = "The database and Redis of an app"),
        (name = "schedules", description = "Commands an app runs on a schedule"),
        (name = "jobs", description = "Background jobs"),
        (name = "settings", description = "Server settings and integrations"),
        (name = "monitoring", description = "Metrics, alerts and the audit log"),
        (name = "firewall", description = "The server's own inbound firewall"),
        (name = "backups", description = "Off-site backups with restic"),
        (name = "assistant", description = "Checks, questions to the AI and the plans they propose"),
        (name = "system")
    )
)]
struct ApiDoc;

fn api() -> OpenApiRouter<AppState> {
    OpenApiRouter::with_openapi(ApiDoc::openapi())
        .routes(routes!(healthz))
        .routes(routes!(docs::openapi_document))
        .merge(sign_in())
        .merge(account())
        .routes(routes!(apps::list_apps, apps::create_app))
        .routes(routes!(
            apps::get_app,
            apps::delete_app,
            app_edit::update_app
        ))
        .routes(routes!(apps::deploy_app))
        .routes(routes!(app_edit::put_domains))
        .routes(routes!(web_protection::put_web_protection))
        .routes(routes!(app_edit::roll_back))
        .routes(routes!(runtime::runtime_logs))
        .routes(routes!(runtime::stop_app))
        .routes(routes!(runtime::start_app))
        .routes(routes!(runtime::restart_app))
        .routes(routes!(databases::put_database, databases::delete_database))
        .routes(routes!(databases::make_dump, databases::download_dump))
        .routes(routes!(databases::put_cache, databases::delete_cache))
        .routes(routes!(templates::create_wordpress))
        .routes(routes!(disk::grow_database))
        .routes(routes!(schedules::put_auto_deploy))
        .routes(routes!(
            push::create_push_webhook,
            push::delete_push_webhook
        ))
        .routes(routes!(
            schedules::list_schedules,
            schedules::create_schedule
        ))
        .routes(routes!(
            schedules::update_schedule,
            schedules::delete_schedule
        ))
        .routes(routes!(schedules::run_schedule))
        .routes(routes!(schedules::list_runs))
        .routes(routes!(schedules::get_run))
        .routes(routes!(apps::build_log))
        .routes(routes!(apps::put_env, apps::delete_env))
        .routes(routes!(
            git_access::put_git_access,
            git_access::delete_git_access
        ))
        .routes(routes!(apps::put_volume, disk::detach_volume))
        .routes(routes!(disk::grow_volume))
        .routes(routes!(apps::list_volumes))
        .routes(routes!(disk::delete_volume))
        .routes(routes!(disk::list_images))
        .routes(routes!(disk::put_image_settings))
        .routes(routes!(disk::clean_images))
        .routes(routes!(files::list_files, files::remove_file))
        .merge(file_bodies())
        .routes(routes!(files::make_folder))
        .routes(routes!(files::rename_file))
        .routes(routes!(jobs::list_jobs))
        .routes(routes!(jobs::get_job))
        .routes(routes!(settings::get_settings))
        .routes(routes!(settings::put_addresses))
        .routes(routes!(
            settings::put_cloudflare,
            settings::delete_cloudflare
        ))
        .routes(routes!(
            public_api::put_public_api,
            public_api::delete_public_api
        ))
        .routes(routes!(monitoring::put_webhook, monitoring::delete_webhook))
        .routes(routes!(monitoring::test_webhook))
        .routes(routes!(monitoring::overview))
        .routes(routes!(monitoring::host_metrics))
        .routes(routes!(monitoring::app_metrics))
        .routes(routes!(monitoring::list_alerts))
        .routes(routes!(monitoring::audit_log))
        .routes(routes!(monitoring::verify_audit))
        .routes(routes!(backups::backup_overview))
        .routes(routes!(
            backups::put_backup_target,
            backups::delete_backup_target
        ))
        .routes(routes!(backups::put_backup_schedule))
        .routes(routes!(backups::run_backup))
        .routes(routes!(backups::list_snapshots))
        .routes(routes!(backups::list_volume_snapshots))
        .routes(routes!(backups::restore_volume))
        .merge(assistant::routes())
        .routes(routes!(firewall::get_firewall, firewall::put_firewall))
        .routes(routes!(firewall::confirm_firewall))
        .routes(routes!(firewall::revert_firewall))
        .routes(routes!(ssh_guard::get_ssh_guard, ssh_guard::put_ssh_guard))
        .routes(routes!(ssh_guard::unblock_ssh))
}

/// Getting in: first setup, login, step-up and `keel recover`.
fn sign_in() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(setup::setup_status))
        .routes(routes!(setup::setup_begin))
        .routes(routes!(setup::setup_complete))
        .routes(routes!(setup::recover_begin))
        .routes(routes!(setup::recover_complete))
        .routes(routes!(auth::login))
        .routes(routes!(passkeys::begin_login))
        .routes(routes!(auth::logout))
        .routes(routes!(auth::whoami))
        .routes(routes!(auth::step_up))
        .routes(routes!(passkeys::begin_step_up))
}

/// What protects the owner's account.
fn account() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .routes(routes!(account::get_account))
        .routes(routes!(account::change_password))
        .routes(routes!(
            account::begin_authenticator,
            account::confirm_authenticator
        ))
        .routes(routes!(account::replace_recovery_codes))
        .routes(routes!(passkeys::begin_adding))
        .routes(routes!(passkeys::add_passkey))
        .routes(routes!(passkeys::delete_passkey))
        .routes(routes!(account::end_other_sessions))
        .routes(routes!(account::end_session))
        .routes(routes!(
            tokens::list_tokens,
            tokens::create_token,
            tokens::revoke_tokens
        ))
        .routes(routes!(tokens::revoke_token))
        .routes(routes!(tokens::get_own_token))
}

/// File contents need other body limits than the usual 2 MiB: uploads are
/// counted while they stream to disk, and text is checked after parsing.
fn file_bodies() -> OpenApiRouter<AppState> {
    OpenApiRouter::new()
        .merge(
            OpenApiRouter::new()
                .routes(routes!(files::download_file, files::upload_file))
                .layer(DefaultBodyLimit::disable()),
        )
        .merge(
            OpenApiRouter::new()
                .routes(routes!(files::read_text, files::save_text))
                .layer(DefaultBodyLimit::max(files::TEXT_BODY_LIMIT)),
        )
}

/// The OpenAPI document, for `cargo xtask openapi` and the web client.
pub fn openapi() -> utoipa::openapi::OpenApi {
    let mut doc = api().split_for_parts().1;
    docs::add_access(&mut doc);
    doc
}

/// The panel's router: the API, security middleware and, when configured,
/// the built web UI with SPA fallback.
pub fn router(state: AppState) -> Router {
    let shell = state
        .config
        .web_dir
        .as_ref()
        .and_then(|d| std::fs::read_to_string(d.join("200.html")).ok());
    let csp = security::content_security_policy(shell.as_deref());
    let csp = HeaderValue::from_str(&csp).unwrap_or(HeaderValue::from_static("default-src 'none'"));
    let (api, _) = api().split_for_parts();
    // Not in the OpenAPI document: MCP describes itself.
    let mcp = mcp::endpoint(api.clone().with_state(state.clone()));
    let mut app = api
        .route(mcp::PATH, mcp)
        .route("/api/{*rest}", any(security::api_not_found));
    if let Some(dir) = state.config.web_dir.clone() {
        let spa = ServeDir::new(&dir).fallback(ServeFile::new(dir.join("200.html")));
        app = app.fallback_service(spa);
    }
    app.with_state(state)
        .layer(middleware::from_fn(security::origin_guard))
        .layer(middleware::from_fn_with_state(csp, security::headers))
}

/// Serves [`router`] on an already-bound listener until `shutdown` resolves.
/// Keeping `axum::serve` here means the binary never depends on axum itself.
pub async fn serve(
    listener: tokio::net::TcpListener,
    state: AppState,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    serve_router(listener, router(state), shutdown).await
}

async fn serve_router(
    listener: tokio::net::TcpListener,
    router: Router,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> std::io::Result<()> {
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await
}
