//! REST API. Every route is declared once in the table below together with the access it needs;
//! the router, the permission checks and the OpenAPI index are all generated from it.
mod account;
mod data;
mod deployments;
mod github;
mod infra;
mod notifications;
mod projects;
mod services;
mod tasks;
mod teams;
mod updates;

use crate::{app::Ctx, crypto, models::User, util};
use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Request, State},
    http::{header, HeaderMap, Method, StatusCode},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post, put},
    Json, Router,
};
use serde_json::{json, Value};

pub struct ApiError(pub StatusCode, pub String);
pub type ApiResult<T = Json<Value>> = Result<T, ApiError>;

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({ "error": self.1 }))).into_response()
    }
}
impl From<anyhow::Error> for ApiError {
    fn from(e: anyhow::Error) -> Self {
        tracing::error!("request failed: {e:#}");
        Self(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
    }
}
pub fn bad(message: impl ToString) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, message.to_string())
}
/// Shows the full cause of an operation the caller can fix, such as a rejected token.
pub fn invalid(e: anyhow::Error) -> ApiError {
    bad(format!("{e:#}"))
}
pub fn conflict(message: impl ToString) -> ApiError {
    ApiError(StatusCode::CONFLICT, message.to_string())
}
pub fn not_found(what: &str) -> ApiError {
    ApiError(StatusCode::NOT_FOUND, format!("{what} not found"))
}
pub fn ok() -> ApiResult {
    Ok(Json(json!({ "ok": true })))
}

#[derive(Clone, Copy, PartialEq, PartialOrd, Debug)]
pub enum Access {
    Public,
    Viewer,
    Member,
    Admin,
}

/// The authenticated caller.
#[derive(Clone, Debug)]
pub struct Auth {
    pub user: User,
    pub read_only: bool,
}
impl Auth {
    pub fn level(&self) -> Access {
        match self.user.role.as_str() {
            "admin" => Access::Admin,
            "member" => Access::Member,
            _ => Access::Viewer,
        }
    }
    /// Reading passwords and data takes as much trust as changing them.
    pub fn may_read_secrets(&self) -> ApiResult<()> {
        if self.can_write() {
            return Ok(());
        }
        Err(ApiError(
            StatusCode::FORBIDDEN,
            "This token is read-only, so it cannot read passwords or data".into(),
        ))
    }
    pub fn can_write(&self) -> bool {
        !self.read_only && self.level() >= Access::Member
    }
}

macro_rules! routes {
    ($($method:ident $path:literal $access:ident $handler:path, $doc:literal;)*) => {
        pub const ROUTES: &[(&str, &str, Access, &str)] = &[$((stringify!($method), $path, Access::$access, $doc)),*];
        fn table(ctx: &Ctx) -> Router<Ctx> {
            Router::new()$(.route($path, $method($handler).layer(middleware::from_fn_with_state((ctx.clone(), Access::$access), guard))))*
        }
    };
}

routes! {
    get "/health" Public account::health, "Liveness probe";
    get "/status" Public account::status, "Version and whether first-run setup is pending";
    post "/setup" Public account::setup, "Create the first administrator";
    post "/login" Public account::login, "Start a browser session";
    post "/logout" Public account::logout, "End the browser session";
    post "/webhooks/{service_id}" Public deployments::webhook, "Receives GitHub and GitLab events";
    post "/webhooks/github/{app_id}" Public deployments::app_webhook, "Receives events of a GitHub App";
    get "/openapi.json" Public openapi, "This API as an OpenAPI document";

    get "/me" Viewer account::me, "The current user";
    patch "/me" Viewer account::update_me, "Change name or password";
    post "/me/two-factor" Viewer account::start_two_factor, "Get a secret for an authenticator app";
    post "/me/two-factor/confirm" Viewer account::confirm_two_factor, "Turn two-factor sign-in on";
    post "/me/two-factor/disable" Viewer account::disable_two_factor, "Turn two-factor sign-in off";
    get "/tokens" Viewer account::tokens, "List your API tokens";
    post "/tokens" Viewer account::create_token, "Create an API token";
    delete "/tokens/{id}" Viewer account::delete_token, "Revoke an API token";
    get "/users" Admin account::users, "List users";
    post "/users" Admin account::create_user, "Add a user";
    patch "/users/{id}" Admin account::update_user, "Change a user's role or password";
    delete "/users/{id}" Admin account::delete_user, "Remove a user";

    get "/teams" Admin teams::list, "List teams with their members";
    post "/teams" Admin teams::create, "Create a team";
    patch "/teams/{id}" Admin teams::rename, "Rename a team";
    delete "/teams/{id}" Admin teams::remove, "Delete a team without projects";
    put "/teams/{id}/members/{user_id}" Admin teams::set_member, "Add someone to a team or change their role in it";
    delete "/teams/{id}/members/{user_id}" Admin teams::remove_member, "Remove someone from a team";

    get "/overview" Viewer projects::overview, "Dashboard summary";
    get "/events" Viewer projects::events, "Change notifications (SSE)";
    get "/activity" Viewer projects::activity, "Activity log";
    get "/projects" Viewer projects::list, "List projects";
    post "/projects" Member projects::create, "Create a project";
    get "/projects/{id}" Viewer projects::get_one, "A project with its services";
    patch "/projects/{id}" Member projects::update, "Rename or describe a project";
    delete "/projects/{id}" Member projects::remove, "Delete a project and everything in it";
    get "/projects/{id}/deployments" Viewer deployments::of_project, "Deployments of a project";
    get "/projects/{id}/domains" Viewer data::project_domains, "Domains of a project";
    get "/projects/{id}/variables" Viewer data::project_variables, "Shared variables";
    put "/projects/{id}/variables" Member data::set_project_variables, "Create or change shared variables";
    delete "/projects/{id}/variables/{key}" Member data::delete_project_variable, "Delete a shared variable";
    post "/projects/{id}/services" Member services::create, "Add an application, database or template";

    get "/services" Viewer services::list, "List all services";
    get "/services/{id}" Viewer services::get_one, "A service";
    patch "/services/{id}" Member services::update, "Change name or configuration";
    delete "/services/{id}" Member services::remove, "Delete a service and its data";
    post "/services/{id}/start" Member services::start, "Start";
    post "/services/{id}/stop" Member services::stop, "Stop";
    post "/services/{id}/restart" Member services::restart, "Restart";
    get "/services/{id}/containers" Viewer services::containers, "Running containers";
    get "/services/{id}/logs" Viewer services::logs, "Recent runtime logs";
    get "/services/{id}/logs/stream" Viewer services::stream_logs, "Live runtime logs (SSE)";
    get "/services/{id}/connection" Member services::connection, "Database connection details";
    post "/services/{id}/volumes" Member data::create_volume, "Attach a persistent volume";
    delete "/volumes/{id}" Member data::delete_volume, "Detach a volume and delete its data";
    get "/metrics/{subject}" Viewer services::metrics, "Resource usage of a service, a project or a server";

    get "/services/{id}/variables" Viewer data::variables, "Variables";
    put "/services/{id}/variables" Member data::set_variables, "Create or change variables";
    delete "/services/{id}/variables/{key}" Member data::delete_variable, "Delete a variable";
    post "/services/{id}/domains" Member data::create_domain, "Add a domain";
    patch "/domains/{id}" Member data::update_domain, "Change a domain";
    delete "/domains/{id}" Member data::delete_domain, "Remove a domain";
    get "/domains/{id}/check" Viewer data::check_domain, "Check DNS";

    get "/services/{id}/deployments" Viewer deployments::of_service, "Deployment history";
    post "/services/{id}/deploy" Member deployments::deploy, "Deploy";
    post "/services/{id}/upload" Member deployments::upload, "Deploy a source archive (tar.gz)";
    get "/services/{id}/previews" Viewer deployments::previews, "Preview environments";
    delete "/previews/{id}" Member deployments::delete_preview, "Remove a preview environment";
    get "/deployments/{id}" Viewer deployments::get_one, "A deployment";
    get "/deployments/{id}/logs" Viewer deployments::logs, "Deployment log";
    get "/deployments/{id}/logs/stream" Viewer deployments::stream_logs, "Live deployment log (SSE)";
    post "/deployments/{id}/cancel" Member deployments::cancel, "Cancel";
    post "/deployments/{id}/redeploy" Member deployments::redeploy, "Build the same commit again with current settings";
    post "/deployments/{id}/rollback" Member deployments::rollback, "Return to this exact release";

    get "/services/{id}/backups" Viewer data::backups, "Backups";
    post "/services/{id}/backups" Member data::create_backup, "Back up now";
    get "/services/{id}/backup-schedule" Viewer data::schedule, "Backup schedule";
    put "/services/{id}/backup-schedule" Member data::set_schedule, "Change the backup schedule";
    post "/backups/{id}/restore" Member data::restore, "Restore";
    get "/backups/{id}/download" Member data::download, "Download a locally stored backup";
    delete "/backups/{id}" Member data::delete_backup, "Delete a backup";

    get "/services/{id}/tasks" Viewer tasks::list, "Scheduled commands";
    post "/services/{id}/tasks" Member tasks::create, "Schedule a command";
    patch "/tasks/{id}" Member tasks::update, "Change a scheduled command";
    delete "/tasks/{id}" Member tasks::remove, "Delete a scheduled command";
    post "/tasks/{id}/run" Member tasks::run, "Run a scheduled command now";
    get "/tasks/{id}/runs" Viewer tasks::runs, "Recent runs with their output";
    get "/templates" Viewer services::templates, "One-click templates";
    get "/engines" Viewer services::engines, "Database engines";
    get "/git/connections" Viewer infra::connections, "Connected Git accounts";
    post "/git/connections" Admin infra::create_connection, "Connect GitHub or GitLab";
    delete "/git/connections/{id}" Admin infra::delete_connection, "Disconnect";
    get "/git/connections/{id}/repositories" Member infra::repositories, "Search repositories";
    get "/git/github-apps" Admin github::list, "GitHub Apps of this instance";
    post "/git/github-apps" Admin github::begin, "Start creating a GitHub App";
    get "/git/github-apps/new/{state}" Admin github::form, "Page that hands the new app over to GitHub";
    post "/git/github-apps/finish" Admin github::finish, "Complete an app with the code from GitHub";
    post "/git/github-apps/sync" Admin github::sync, "Refresh the accounts that installed the apps";
    delete "/git/github-apps/{id}" Admin github::remove, "Uninstall and forget a GitHub App";
    post "/git/detect" Member infra::detect, "Inspect a repository and suggest a configuration";

    get "/servers" Viewer infra::servers, "List servers";
    post "/servers" Admin infra::create_server, "Add a server";
    get "/servers/{id}" Viewer infra::server, "A server";
    patch "/servers/{id}" Admin infra::update_server, "Change name or address";
    delete "/servers/{id}" Admin infra::delete_server, "Remove a server";
    post "/servers/{id}/provision" Admin infra::provision, "Check and prepare again";
    post "/servers/{id}/prune" Admin infra::prune, "Free the build cache";
    get "/ssh-key" Admin infra::ssh_key, "Public key to authorise on remote servers";
    get "/notifications" Admin notifications::list, "Notification channels";
    post "/notifications" Admin notifications::create, "Add a channel";
    patch "/notifications/{id}" Admin notifications::update, "Pause a channel or change its events";
    delete "/notifications/{id}" Admin notifications::remove, "Remove a channel";
    post "/notifications/{id}/test" Admin notifications::test, "Send a test message";
    get "/registries" Admin infra::registries, "Private image registries";
    post "/registries" Admin infra::create_registry, "Add registry credentials";
    delete "/registries/{id}" Admin infra::delete_registry, "Remove registry credentials";
    get "/backup-destinations" Viewer infra::destinations, "S3-compatible backup storage";
    post "/backup-destinations" Admin infra::create_destination, "Add backup storage";
    delete "/backup-destinations/{id}" Admin infra::delete_destination, "Remove backup storage";
    get "/settings" Admin infra::settings, "Instance settings";
    patch "/settings" Admin infra::update_settings, "Change instance settings";
    get "/system/update" Admin updates::get, "This version of Hosty and what its release channel offers";
    post "/system/update/check" Admin updates::check, "Look for a new version now";
    patch "/system/update" Admin updates::configure, "Choose the release channel or automatic updates";
    post "/system/update/apply" Admin updates::apply, "Install the new version; Hosty restarts";
}

async fn openapi() -> Json<Value> {
    let mut paths = serde_json::Map::new();
    for (method, path, access, doc) in ROUTES {
        let params: Vec<Value> = path
            .split('/')
            .filter_map(|s| s.strip_prefix('{')?.strip_suffix('}'))
            .map(|n| json!({ "name": n, "in": "path", "required": true, "schema": { "type": "string" } }))
            .collect();
        let entry = paths.entry(path.to_string()).or_insert_with(|| json!({}));
        entry[*method] = json!({
            "summary": doc, "parameters": params, "x-access": format!("{access:?}").to_lowercase(),
            "security": if *access == Access::Public { json!([]) } else { json!([{ "token": [] }]) },
            "responses": { "200": { "description": "Success" } }
        });
    }
    Json(json!({
        "openapi": "3.1.0",
        "info": { "title": "Hosty API", "version": crate::update::VERSION },
        "servers": [{ "url": "/api/v1" }],
        "paths": paths,
        "components": { "securitySchemes": { "token": { "type": "http", "scheme": "bearer" } } }
    }))
}

pub fn router(ctx: Ctx) -> Router {
    let api = table(&ctx)
        .layer(DefaultBodyLimit::max(2 << 20))
        .fallback(|| async { ApiError(StatusCode::NOT_FOUND, "Unknown API endpoint".into()) });
    let mcp = post(crate::mcp::http).layer(middleware::from_fn_with_state(
        (ctx.clone(), Access::Viewer),
        guard,
    ));
    Router::new()
        .nest("/api/v1", api)
        .route("/mcp", mcp)
        .fallback(crate::ui::serve)
        .layer(middleware::from_fn(headers))
        .with_state(ctx)
}

/// What every answer carries, whoever produced it.
async fn headers(req: Request<Body>, next: Next) -> Response {
    let https = req
        .headers()
        .get("x-forwarded-proto")
        .is_some_and(|p| p == "https");
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    let mut set = |k: header::HeaderName, v: &'static str| {
        h.entry(k).or_insert(header::HeaderValue::from_static(v));
    };
    set(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    set(header::X_FRAME_OPTIONS, "DENY");
    set(header::REFERRER_POLICY, "same-origin");
    // Answers of the API hold secrets; pages and assets set their own policy.
    set(header::CACHE_CONTROL, "no-store");
    set(
        header::HeaderName::from_static("permissions-policy"),
        "camera=(), microphone=(), geolocation=(), payment=(), usb=()",
    );
    set(
        header::HeaderName::from_static("cross-origin-opener-policy"),
        "same-origin",
    );
    if https {
        set(header::STRICT_TRANSPORT_SECURITY, "max-age=31536000");
    }
    res
}

pub fn cookie(headers: &HeaderMap) -> Option<&str> {
    let all = headers.get(header::COOKIE)?.to_str().ok()?;
    all.split(';')
        .find_map(|c| c.trim().strip_prefix("hosty_session="))
}

fn authenticate(ctx: &Ctx, headers: &HeaderMap, method: &Method) -> ApiResult<Option<Auth>> {
    let user = |id: &str| ctx.db.one::<User>("SELECT * FROM users WHERE id=?1", [id]);
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if let Some(token) = bearer {
        let row: Option<Value> = ctx.db.one(
            "SELECT id, user_id, scope, last_used_at FROM api_tokens WHERE token_hash=?1",
            [crypto::sha256_hex(token)],
        )?;
        let Some(row) = row else { return Ok(None) };
        let now = util::now();
        if now - row["last_used_at"].as_i64().unwrap_or(0) > 60_000 {
            ctx.db.exec(
                "UPDATE api_tokens SET last_used_at=?2 WHERE id=?1",
                rusqlite::params![row["id"].as_str(), now],
            )?;
        }
        let user = user(row["user_id"].as_str().unwrap_or_default())?;
        return Ok(user.map(|user| Auth {
            user,
            read_only: row["scope"] != "write",
        }));
    }
    let Some(token) = cookie(headers) else {
        return Ok(None);
    };
    if method != Method::GET && !same_origin(headers) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Cross-site request refused".into(),
        ));
    }
    let id: Option<String> = ctx.db.scalar(
        "SELECT user_id FROM sessions WHERE token_hash=?1 AND expires_at>?2",
        rusqlite::params![crypto::sha256_hex(token), util::now()],
    )?;
    let user = id.map(|id| user(&id)).transpose()?.flatten();
    Ok(user.map(|user| Auth {
        user,
        read_only: false,
    }))
}

/// Cookie-authenticated writes must come from the dashboard itself.
pub fn same_origin(headers: &HeaderMap) -> bool {
    let value = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    if let Some(site) = value("sec-fetch-site") {
        return site == "same-origin" || site == "none";
    }
    match value("origin") {
        Some(origin) => origin.split_once("://").map(|(_, h)| h) == value("host"),
        None => false,
    }
}

async fn guard(
    State((ctx, access)): State<(Ctx, Access)>,
    mut req: Request<Body>,
    next: Next,
) -> Response {
    if access == Access::Public {
        return next.run(req).await;
    }
    let mut auth = match authenticate(&ctx, req.headers(), req.method()) {
        Ok(Some(auth)) => auth,
        Ok(None) => {
            return ApiError(StatusCode::UNAUTHORIZED, "Sign in to continue".into()).into_response()
        }
        Err(e) => return e.into_response(),
    };
    if let Err(e) = teams::scope(&ctx, &mut auth, req.uri().path()) {
        return e.into_response();
    }
    // MCP requests are always POST; each tool call is checked again as the API request it maps to.
    let write = req.method() != Method::GET && req.uri().path() != "/mcp";
    if auth.level() < access || (write && auth.read_only) {
        let message = if auth.read_only && write {
            "This token is read-only"
        } else {
            "Your role does not allow this"
        };
        return ApiError(StatusCode::FORBIDDEN, message.into()).into_response();
    }
    req.extensions_mut().insert(auth);
    next.run(req).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_checks() {
        let h = |pairs: &[(&'static str, &str)]| {
            let mut m = HeaderMap::new();
            pairs.iter().for_each(|(k, v)| {
                m.insert(*k, v.parse().unwrap());
            });
            m
        };
        assert!(same_origin(&h(&[("sec-fetch-site", "same-origin")])));
        assert!(!same_origin(&h(&[
            ("sec-fetch-site", "cross-site"),
            ("origin", "https://a.b"),
            ("host", "a.b")
        ])));
        assert!(same_origin(&h(&[
            ("origin", "https://a.b:1"),
            ("host", "a.b:1")
        ])));
        assert!(!same_origin(&h(&[
            ("origin", "https://evil"),
            ("host", "a.b")
        ])));
        assert!(!same_origin(&h(&[])));
    }

    #[test]
    fn routes_with_an_id_respect_teams() {
        // Everything else with an id belongs to the instance or to the caller.
        let shared = [
            "/webhooks",
            "/tokens",
            "/users",
            "/teams",
            "/git",
            "/servers",
            "/registries",
            "/backup-destinations",
            "/notifications",
        ];
        for (method, path, ..) in ROUTES {
            assert!(
                !path.contains('{')
                    || teams::covers(path)
                    || shared.iter().any(|s| path.starts_with(s)),
                "{method} {path}"
            );
        }
    }

    #[test]
    fn writes_need_more_than_viewer_access() {
        // users manage these for themselves
        let own = [
            "/me",
            "/me/two-factor",
            "/me/two-factor/confirm",
            "/me/two-factor/disable",
            "/tokens",
            "/tokens/{id}",
        ];
        for (method, path, access, _) in ROUTES {
            assert!(
                *method == "get"
                    || matches!(access, Access::Public | Access::Member | Access::Admin)
                    || own.contains(path),
                "{method} {path}"
            );
        }
    }
}
