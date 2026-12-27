//! GitHub Apps made through GitHub's manifest flow, so nobody has to create or paste a token.
//!
//! The browser posts a manifest to GitHub, GitHub sends it back with a code, and the code is
//! exchanged for the app's private key. Every account that installs the app becomes a Git
//! connection whose short-lived tokens are signed for on demand.
use crate::{app::Ctx, git, models::*, util};
use anyhow::{anyhow, bail, Context, Result};
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
use reqwest::Method;
use serde_json::{json, Value};

const PENDING_FOR: i64 = 60 * 60 * 1000; // how long GitHub keeps the code valid
const TOKEN_FOR: i64 = 50 * 60 * 1000; // tokens last an hour

/// An app being created: what to send to GitHub and where it will answer.
#[derive(Clone)]
pub struct Pending {
    /// Address people open, such as https://github.com
    pub web: String,
    pub organization: Option<String>,
    /// Address the browser uses for this dashboard
    pub origin: String,
    created_at: i64,
}

/// Remembers a creation and returns its unguessable state.
pub fn begin(ctx: &Ctx, web: &str, organization: Option<String>, origin: String) -> String {
    let state = util::random(32);
    let mut all = ctx.github_pending.lock().unwrap();
    let now = util::now();
    all.retain(|_, p| now - p.created_at < PENDING_FOR);
    all.insert(
        state.clone(),
        Pending {
            web: web.into(),
            organization,
            origin,
            created_at: now,
        },
    );
    state
}

pub fn pending(ctx: &Ctx, state: &str, take: bool) -> Option<Pending> {
    let mut all = ctx.github_pending.lock().unwrap();
    let p = if take {
        all.remove(state)
    } else {
        all.get(state).cloned()
    };
    p.filter(|p| util::now() - p.created_at < PENDING_FOR)
}

fn api_address(web: &str) -> &str {
    if web == "https://github.com" {
        "https://api.github.com"
    } else {
        web
    }
}

/// GitHub refuses apps whose webhook address it cannot reach, so those are made without one.
pub fn reachable(url: &str) -> bool {
    let Ok(url) = reqwest::Url::parse(url) else {
        return false;
    };
    let host = url.host_str().unwrap_or_default();
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        let [a, b, ..] = ip.octets();
        return !(ip.is_private()
            || ip.is_loopback()
            || ip.is_link_local()
            || ip.is_unspecified()
            || (a == 100 && (64..128).contains(&b)));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<std::net::Ipv6Addr>() {
        let first = ip.segments()[0];
        return !(ip.is_loopback() || first & 0xfe00 == 0xfc00 || first & 0xffc0 == 0xfe80);
    }
    host.contains('.')
        && ![".local", ".internal", ".lan"]
            .iter()
            .any(|s| host.ends_with(s))
}

fn hook_url(ctx: &Ctx, id: &str) -> String {
    format!("{}/api/v1/webhooks/github/{id}", ctx.dashboard_url())
}

/// Whether webhooks are part of an app made for this Enterprise or cloud address.
fn wants_hooks(ctx: &Ctx, web: &str) -> bool {
    // An Enterprise server may well share our private network.
    web != "https://github.com" || reachable(&ctx.dashboard_url())
}

/// The address to post the manifest to, and the manifest itself. The app's id here is the state's
/// first characters, because the webhook address must be known before GitHub has created anything.
pub fn manifest(ctx: &Ctx, state: &str, p: &Pending) -> (String, Value) {
    let target = match &p.organization {
        Some(org) => format!("{}/organizations/{org}/settings/apps/new", p.web),
        None => format!("{}/settings/apps/new", p.web),
    };
    let mut m = json!({
        "name": format!("Hosty-{}", &state[state.len() - 6..]),
        "url": ctx.dashboard_url(),
        "description": "Deploys repositories to a self-hosted Hosty server.",
        "redirect_url": format!("{}/settings/git", p.origin),
        "setup_url": format!("{}/settings/git?installed=1", p.origin),
        "setup_on_update": true,
        "public": false,
        "default_permissions": { "contents": "read", "metadata": "read", "pull_requests": "write", "statuses": "write" },
    });
    if wants_hooks(ctx, &p.web) {
        m["hook_attributes"] = json!({ "url": hook_url(ctx, &app_key(state)), "active": true });
        m["default_events"] = json!(["push", "pull_request"]);
    }
    (format!("{target}?state={state}"), m)
}

fn app_key(state: &str) -> String {
    format!("gha_{}", &state[..12])
}

/// Exchanges the code GitHub sent back for the app and stores it.
pub async fn finish(ctx: &Ctx, state: &str, code: &str) -> Result<GithubApp> {
    if code.is_empty() || !code.chars().all(|c| c.is_ascii_alphanumeric()) {
        bail!("GitHub returned an unexpected code");
    }
    let p = pending(ctx, state, true)
        .ok_or_else(|| anyhow!("This link has expired. Start again with Connect GitHub"))?;
    let base = api_address(&p.web);
    let path = format!("/app-manifests/{code}/conversions");
    let v = git::api(ctx, "github", base, None, Method::POST, &path, None).await?;
    let text = |v: &Value| v.as_str().map(String::from);
    let missing = || anyhow!("GitHub returned an incomplete app");
    let key = text(&v["pem"]).ok_or_else(missing)?;
    signing_key(&key)?;
    let html_url = text(&v["html_url"]).ok_or_else(missing)?;
    if !html_url.starts_with(&format!("{}/", p.web)) {
        bail!("GitHub returned an unexpected address");
    }
    let id = app_key(state);
    // Without a webhook there is no secret; a random one makes sure nothing passes the check.
    let secret = text(&v["webhook_secret"]).unwrap_or_else(|| util::random(40));
    ctx.db.exec(
        "INSERT INTO github_apps (id, app_id, slug, name, owner, owner_is_org, base_url, html_url, private_key_enc, webhook_secret_enc, webhooks, created_at)
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12)",
        rusqlite::params![
            id,
            v["id"].as_i64().ok_or_else(missing)?,
            text(&v["slug"]).ok_or_else(missing)?,
            text(&v["name"]).ok_or_else(missing)?,
            text(&v["owner"]["login"]).unwrap_or_default(),
            v["owner"]["type"] == "Organization",
            base,
            html_url,
            ctx.vault.seal(&key),
            ctx.vault.seal(&secret),
            wants_hooks(ctx, &p.web),
            util::now()
        ],
    )?;
    find(ctx, &id)
}

pub fn find(ctx: &Ctx, id: &str) -> Result<GithubApp> {
    ctx.db
        .one("SELECT * FROM github_apps WHERE id=?1", [id])?
        .ok_or_else(|| anyhow!("the GitHub App no longer exists"))
}

pub fn all(ctx: &Ctx) -> Result<Vec<GithubApp>> {
    ctx.db
        .all("SELECT * FROM github_apps ORDER BY created_at", [])
}

fn signing_key(pem: &str) -> Result<ring::signature::RsaKeyPair> {
    let body: String = pem
        .lines()
        .filter(|l| !l.starts_with("-----"))
        .map(str::trim)
        .collect();
    let der = STANDARD.decode(body).context("reading the app's key")?;
    if pem.contains("BEGIN RSA PRIVATE KEY") {
        ring::signature::RsaKeyPair::from_der(&der)
    } else {
        ring::signature::RsaKeyPair::from_pkcs8(&der)
    }
    .map_err(|e| anyhow!("reading the app's key: {e}"))
}

/// A token that proves we are the app itself, valid for a few minutes.
fn app_token(pem: &str, app_id: i64, now: i64) -> Result<String> {
    let key = signing_key(pem)?;
    let part = |v: Value| URL_SAFE_NO_PAD.encode(v.to_string());
    // Backdated so a clock that is slightly ahead does not matter.
    let claims = json!({ "iat": now - 60, "exp": now + 480, "iss": app_id.to_string() });
    let signed = format!(
        "{}.{}",
        part(json!({ "alg": "RS256", "typ": "JWT" })),
        part(claims)
    );
    let mut signature = vec![0; key.public().modulus_len()];
    key.sign(
        &ring::signature::RSA_PKCS1_SHA256,
        &ring::rand::SystemRandom::new(),
        signed.as_bytes(),
        &mut signature,
    )
    .map_err(|_| anyhow!("could not sign with the app's key"))?;
    Ok(format!("{signed}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

async fn call(
    ctx: &Ctx,
    app: &GithubApp,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let token = app_token(
        &ctx.vault.unseal(&app.private_key_enc)?,
        app.app_id,
        util::now() / 1000,
    )?;
    git::api(
        ctx,
        "github",
        &app.base_url,
        Some(&token),
        method,
        path,
        body,
    )
    .await
}

/// The access token of a connection made through an app.
pub async fn installation_token(ctx: &Ctx, c: &GitConnection) -> Result<String> {
    let (Some(app), Some(installation)) = (&c.app_id, c.installation_id) else {
        bail!("not a GitHub App connection")
    };
    if let Some((token, until)) = ctx.github_tokens.lock().unwrap().get(&c.id) {
        if *until > util::now() {
            return Ok(token.clone());
        }
    }
    let app = find(ctx, app)?;
    let path = format!("/app/installations/{installation}/access_tokens");
    let v = call(ctx, &app, Method::POST, &path, None)
        .await
        .with_context(|| {
            format!(
                "The app “{}” has no access to {}. Install it again under Settings → Git",
                app.name, c.account
            )
        })?;
    let token = v["token"]
        .as_str()
        .ok_or_else(|| anyhow!("GitHub returned no token"))?;
    ctx.github_tokens
        .lock()
        .unwrap()
        .insert(c.id.clone(), (token.into(), util::now() + TOKEN_FOR));
    Ok(token.into())
}

/// Makes the connections match the accounts that have the app installed.
pub async fn sync(ctx: &Ctx, app: &GithubApp) -> Result<()> {
    let v = call(
        ctx,
        app,
        Method::GET,
        "/app/installations?per_page=100",
        None,
    )
    .await?;
    let mut present = Vec::new();
    for i in v.as_array().into_iter().flatten() {
        let Some(id) = i["id"].as_i64() else { continue };
        let account = i["account"]["login"].as_str().unwrap_or_default();
        present.push(id);
        ctx.db.exec(
            "INSERT INTO git_connections (id, provider, name, base_url, token_enc, account, created_at, app_id, installation_id, manage_url)
             VALUES (?1,'github',?2,?3,'',?4,?5,?6,?7,?8)
             ON CONFLICT (app_id, installation_id) DO UPDATE SET name=excluded.name, account=excluded.account, manage_url=excluded.manage_url",
            rusqlite::params![
                util::id("git"),
                format!("GitHub · {account}"),
                app.base_url,
                account,
                util::now(),
                app.id,
                id,
                i["html_url"].as_str()
            ],
        )?;
    }
    let known: Vec<GitConnection> = ctx
        .db
        .all("SELECT * FROM git_connections WHERE app_id=?1", [&app.id])?;
    for c in known {
        if c.installation_id.is_some_and(|i| present.contains(&i)) {
            continue;
        }
        ctx.github_tokens.lock().unwrap().remove(&c.id);
        // Services keep their settings; their next deployment explains what is wrong.
        if used_by(ctx, &c.id)? == 0 {
            ctx.db
                .exec("DELETE FROM git_connections WHERE id=?1", [&c.id])?;
        }
    }
    ctx.emit("git", None, None, None);
    Ok(())
}

pub fn used_by(ctx: &Ctx, connection: &str) -> Result<i64> {
    Ok(ctx
        .db
        .scalar(
            "SELECT count(*) FROM services WHERE json_extract(config,'$.source.connection_id')=?1",
            [connection],
        )?
        .unwrap_or(0))
}

/// Removes the app from an account at GitHub. Already being gone is fine.
pub async fn uninstall(ctx: &Ctx, c: &GitConnection) -> Result<()> {
    let (Some(app), Some(installation)) = (&c.app_id, c.installation_id) else {
        return Ok(());
    };
    let app = find(ctx, app)?;
    let v: Value = call(
        ctx,
        &app,
        Method::GET,
        "/app/installations?per_page=100",
        None,
    )
    .await?;
    let still = v
        .as_array()
        .is_some_and(|l| l.iter().any(|i| i["id"].as_i64() == Some(installation)));
    if still {
        let path = format!("/app/installations/{installation}");
        call(ctx, &app, Method::DELETE, &path, None).await?;
    }
    ctx.github_tokens.lock().unwrap().remove(&c.id);
    Ok(())
}

/// Points every app at the dashboard's current address.
pub async fn update_hooks(ctx: &Ctx) {
    for app in all(ctx).unwrap_or_default() {
        if app.webhooks == 0 {
            continue;
        }
        let body = json!({ "url": hook_url(ctx, &app.id), "content_type": "json" });
        if let Err(e) = call(ctx, &app, Method::PATCH, "/app/hook/config", Some(body)).await {
            tracing::warn!("updating the webhook address of {}: {e:#}", app.name);
        }
    }
}

/// Where the owner deletes the app; GitHub has no API for that.
pub fn settings_url(app: &GithubApp) -> String {
    let web = if app.base_url == "https://api.github.com" {
        "https://github.com"
    } else {
        &app.base_url
    };
    if app.owner_is_org == 1 {
        format!(
            "{web}/organizations/{}/settings/apps/{}/advanced",
            app.owner, app.slug
        )
    } else {
        format!("{web}/settings/apps/{}/advanced", app.slug)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_addresses_are_not_reachable() {
        for url in [
            "http://192.168.1.4:8787",
            "http://10.0.0.1",
            "http://localhost:8787",
            "http://100.100.1.1",
            "http://[::1]:8787",
            "http://[fd00::1]",
            "http://nas.local",
            "http://nas",
        ] {
            assert!(!reachable(url), "{url}");
        }
        for url in [
            "https://hosty.example.com",
            "http://185.1.2.3:8787",
            "http://[2a01:4f8::1]:8787",
        ] {
            assert!(reachable(url), "{url}");
        }
    }

    #[test]
    fn a_malformed_key_is_an_error() {
        assert!(app_token("-----BEGIN RSA PRIVATE KEY-----\nAAAA\n", 1, 0).is_err());
        assert!(app_token("not a key", 1, 0).is_err());
    }
}
