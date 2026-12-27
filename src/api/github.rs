//! Creating and managing GitHub Apps from the dashboard.
use super::*;
use crate::{github_app, models::*};
use axum::extract::Path;
use axum::Extension;
use serde::Deserialize;

fn view(app: &GithubApp) -> Value {
    let mut v = json!(app);
    v["install_url"] = json!(format!("{}/installations/new", app.html_url));
    v["settings_url"] = json!(github_app::settings_url(app));
    v
}

pub async fn list(State(ctx): State<Ctx>) -> ApiResult {
    Ok(Json(github_app::all(&ctx)?.iter().map(view).collect()))
}

#[derive(Deserialize)]
pub struct BeginBody {
    #[serde(default)]
    organization: String,
    #[serde(default)]
    base_url: String,
}

pub async fn begin(
    State(ctx): State<Ctx>,
    headers: HeaderMap,
    Json(b): Json<BeginBody>,
) -> ApiResult {
    let web = b.base_url.trim().trim_end_matches('/');
    let web = match web.strip_suffix("/api/v3").unwrap_or(web) {
        "" | "https://api.github.com" => "https://github.com",
        url => url,
    };
    // Reduced to its origin, because it ends up in a page and its security policy.
    let web = reqwest::Url::parse(web)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https") && u.has_host())
        .ok_or_else(|| bad("The address must start with https://"))?
        .origin()
        .ascii_serialization();
    let organization = Some(b.organization.trim().to_string()).filter(|o| !o.is_empty());
    if organization
        .as_ref()
        .is_some_and(|o| o.len() > 39 || !o.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
    {
        return Err(bad(
            "Enter the organization's name as it appears in its GitHub address",
        ));
    }
    // GitHub sends the browser back to the address it came from.
    let origin = headers
        .get(header::ORIGIN)
        .and_then(|v| v.to_str().ok())
        .filter(|o| o.starts_with("http"))
        .map_or_else(|| ctx.dashboard_url(), String::from);
    let state = github_app::begin(&ctx, &web, organization, origin);
    Ok(Json(json!({
        "url": format!("/api/v1/git/github-apps/new/{state}"),
        "webhooks": web != "https://github.com" || github_app::reachable(&ctx.dashboard_url()),
    })))
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// GitHub only accepts the manifest as a form post from the browser. This page sends it.
pub async fn form(State(ctx): State<Ctx>, Path(state): Path<String>) -> Response {
    let Some(p) = github_app::pending(&ctx, &state, false) else {
        return (StatusCode::SEE_OTHER, [(header::LOCATION, "/settings/git")]).into_response();
    };
    let (target, manifest) = github_app::manifest(&ctx, &state, &p);
    let nonce = util::random(24);
    let page = format!(
        r#"<!doctype html><html lang="en"><meta charset="utf-8"><title>Opening GitHub</title><meta name="color-scheme" content="light dark">
<body style="font:16px system-ui;display:grid;place-items:center;min-height:90vh"><form method="post" action="{}"><input type="hidden" name="manifest" value="{}"><button style="font:inherit;padding:.6em 1.2em">Continue to GitHub</button></form>
<script nonce="{nonce}">document.forms[0].submit()</script></body></html>"#,
        escape(&target),
        escape(&manifest.to_string())
    );
    let policy = format!("default-src 'none'; style-src 'unsafe-inline'; script-src 'nonce-{nonce}'; form-action {}; frame-ancestors 'none'; base-uri 'none'", p.web);
    let headers = [
        (header::CONTENT_TYPE, "text/html; charset=utf-8".to_string()),
        (header::CACHE_CONTROL, "no-store".into()),
        (header::CONTENT_SECURITY_POLICY, policy),
    ];
    (headers, page).into_response()
}

#[derive(Deserialize)]
pub struct FinishBody {
    state: String,
    code: String,
}

pub async fn finish(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<FinishBody>,
) -> ApiResult {
    let app = github_app::finish(&ctx, &b.state, &b.code)
        .await
        .map_err(invalid)?;
    ctx.activity(
        &auth.user.name,
        "git.connected",
        &format!("GitHub App {} was created", app.name),
        None,
        None,
    );
    Ok(Json(view(&app)))
}

pub async fn sync(State(ctx): State<Ctx>) -> ApiResult {
    for app in github_app::all(&ctx)? {
        github_app::sync(&ctx, &app).await.map_err(invalid)?;
    }
    super::infra::connections(State(ctx)).await
}

pub async fn remove(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let app = github_app::find(&ctx, &id).map_err(|_| not_found("GitHub App"))?;
    let connections: Vec<GitConnection> = ctx
        .db
        .all("SELECT * FROM git_connections WHERE app_id=?1", [&id])?;
    for c in &connections {
        let used = github_app::used_by(&ctx, &c.id)?;
        if used > 0 {
            return Err(conflict(format!("{used} service(s) still use {}", c.name)));
        }
    }
    for c in &connections {
        // The app may already be deleted at GitHub; forgetting it here must still work.
        if let Err(e) = github_app::uninstall(&ctx, c).await {
            tracing::warn!("uninstalling {} from {}: {e:#}", app.name, c.account);
        }
    }
    ctx.db.exec("DELETE FROM github_apps WHERE id=?1", [&id])?;
    Ok(Json(
        json!({ "settings_url": github_app::settings_url(&app) }),
    ))
}
