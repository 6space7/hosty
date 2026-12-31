//! Servers, Git accounts, registries, backup storage and instance settings.
use super::*;
use crate::{deploy, git, github_app, jobs, models::*, proxy, s3, servers as srv, util};
use axum::extract::{Path, Query};
use axum::Extension;
use serde::Deserialize;

// --- servers ---

fn find_server(ctx: &Ctx, id: &str) -> ApiResult<Server> {
    ctx.db.server(id)?.ok_or_else(|| not_found("Server"))
}

pub async fn servers(State(ctx): State<Ctx>) -> ApiResult {
    let mut out = Vec::new();
    for s in ctx
        .db
        .all::<Server>("SELECT * FROM servers ORDER BY is_local DESC, name", [])?
    {
        out.push(srv::details(&ctx, &s).await);
    }
    Ok(Json(out.into()))
}

pub async fn server(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    let hidden = teams::hidden(&ctx, &auth)?;
    let s = find_server(&ctx, &id)?;
    let mut v = srv::details(&ctx, &s).await;
    let services: Vec<Service> = ctx.db.all(
        "SELECT * FROM services WHERE server_id=?1 AND desired_state<>'deleting' ORDER BY name",
        [&id],
    )?;
    v["services"] = services
        .iter()
        .filter(|s| !hidden.contains(&s.project_id))
        .map(|s| super::services::view_for(&ctx, s, &auth))
        .collect::<ApiResult<Vec<_>>>()?
        .into();
    Ok(Json(v))
}

#[derive(Deserialize)]
pub struct ServerBody {
    name: Option<String>,
    host: Option<String>,
    ssh_port: Option<u16>,
    ssh_user: Option<String>,
}

/// These values become `ssh` arguments.
fn check_ssh(host: &str, user: &str) -> ApiResult<()> {
    let host_ok = host.parse::<std::net::IpAddr>().is_ok()
        || (!host.is_empty()
            && !host.starts_with('-')
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c)));
    if !host_ok {
        return Err(bad("Enter an IP address or hostname"));
    }
    if user.is_empty()
        || user.starts_with('-')
        || !user
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
    {
        return Err(bad("The SSH user name is not valid"));
    }
    Ok(())
}

pub async fn create_server(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<ServerBody>,
) -> ApiResult {
    let host = b.host.unwrap_or_default().trim().to_string();
    let user = b
        .ssh_user
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "root".into());
    check_ssh(&host, &user)?;
    let name = b
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| host.clone());
    if ctx
        .db
        .scalar::<i64>("SELECT 1 FROM servers WHERE name=?1", [&name])?
        .is_some()
    {
        return Err(conflict("A server with this name already exists"));
    }
    ctx.tunnels.public_key().await?;
    let id = util::id("srv");
    ctx.db.exec(
        "INSERT INTO servers (id, name, host, ssh_port, ssh_user, status, created_at) VALUES (?1,?2,?3,?4,?5,'provisioning',?6)",
        rusqlite::params![id, name, host, b.ssh_port.unwrap_or(22), user, util::now()],
    )?;
    jobs::enqueue(&ctx, "provision_server", &id, &id, 1)?;
    ctx.activity(
        &auth.user.name,
        "server.added",
        &format!("Server {name} was added"),
        None,
        None,
    );
    ctx.emit("server", None, None, Some(&id));
    server(State(ctx), Extension(auth), Path(id)).await
}

pub async fn update_server(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
    Json(b): Json<ServerBody>,
) -> ApiResult {
    let s = find_server(&ctx, &id)?;
    let host = b.host.map(|h| h.trim().to_string()).unwrap_or(s.host);
    let user = b.ssh_user.unwrap_or(s.ssh_user);
    check_ssh(&host, &user)?;
    let name = b
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or(s.name);
    ctx.db.exec(
        "UPDATE servers SET name=?2, host=?3, ssh_port=?4, ssh_user=?5 WHERE id=?1",
        rusqlite::params![id, name, host, b.ssh_port.unwrap_or(s.ssh_port), user],
    )?;
    ctx.emit("server", None, None, Some(&id));
    server(State(ctx), Extension(auth), Path(id)).await
}

pub async fn delete_server(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    let s = find_server(&ctx, &id)?;
    if s.is_local {
        return Err(bad("The server Hosty runs on cannot be removed"));
    }
    if ctx
        .db
        .scalar::<i64>("SELECT count(*) FROM services WHERE server_id=?1", [&id])?
        .unwrap_or(0)
        > 0
    {
        return Err(conflict("Delete or move the services on this server first"));
    }
    // The proxy is all that is left; an unreachable server must not block removal.
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        ctx.docker(&s).remove(&proxy::container(&ctx)),
    )
    .await;
    ctx.tunnels.close(&id);
    ctx.db.exec("DELETE FROM metrics WHERE subject=?1", [&id])?;
    ctx.db.exec("DELETE FROM servers WHERE id=?1", [&id])?;
    ctx.activity(
        &auth.user.name,
        "server.removed",
        &format!("Server {} was removed", s.name),
        None,
        None,
    );
    ctx.emit("server", None, None, Some(&id));
    ok()
}

pub async fn provision(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    find_server(&ctx, &id)?;
    srv::set_status(&ctx, &id, "provisioning", Some("Waiting to start"))?;
    jobs::enqueue(&ctx, "provision_server", &id, &id, 1)?;
    ok()
}

pub async fn prune(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let docker = ctx.docker(&find_server(&ctx, &id)?);
    let freed = docker.prune_build_cache(None).await?;
    crate::deploy::build::release_builder(&ctx, &docker, true).await;
    Ok(Json(json!({ "freed": freed })))
}

pub async fn ssh_key(State(ctx): State<Ctx>) -> ApiResult {
    Ok(Json(
        json!({ "public_key": ctx.tunnels.public_key().await? }),
    ))
}

// --- git ---

pub async fn connections(State(ctx): State<Ctx>) -> ApiResult {
    Ok(Json(json!(ctx.db.all::<GitConnection>(
        "SELECT * FROM git_connections ORDER BY created_at",
        []
    )?)))
}

#[derive(Deserialize)]
pub struct ConnectionBody {
    provider: String,
    token: String,
    #[serde(default)]
    base_url: String,
}

pub async fn create_connection(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<ConnectionBody>,
) -> ApiResult {
    let default = match b.provider.as_str() {
        "github" => "https://api.github.com",
        "gitlab" => "https://gitlab.com",
        _ => return Err(bad("Choose GitHub or GitLab")),
    };
    let base = b.base_url.trim().trim_end_matches('/');
    let base = match base.strip_suffix("/api/v3").unwrap_or(base) {
        "" | "https://github.com" => default.to_string(),
        url if url.starts_with("https://") || url.starts_with("http://") => url.to_string(),
        _ => return Err(bad("The address must start with https://")),
    };
    let token = b.token.trim();
    let account = git::whoami(&ctx, &b.provider, &base, token)
        .await
        .map_err(invalid)?;
    let id = util::id("git");
    let label = if b.provider == "github" {
        "GitHub"
    } else {
        "GitLab"
    };
    ctx.db.exec(
        "INSERT INTO git_connections (id, provider, name, base_url, token_enc, account, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7)",
        rusqlite::params![
            id,
            b.provider,
            format!("{label} · {account}"),
            base,
            ctx.vault.seal(token),
            account,
            util::now()
        ],
    )?;
    ctx.activity(
        &auth.user.name,
        "git.connected",
        &format!("{label} account {account} was connected"),
        None,
        None,
    );
    Ok(Json(json!(ctx.db.one::<GitConnection>(
        "SELECT * FROM git_connections WHERE id=?1",
        [&id]
    )?)))
}

pub async fn delete_connection(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let c: GitConnection = ctx
        .db
        .one("SELECT * FROM git_connections WHERE id=?1", [&id])?
        .ok_or_else(|| not_found("Connection"))?;
    let used = github_app::used_by(&ctx, &id)?;
    if used > 0 {
        return Err(conflict(format!(
            "{used} service(s) still use this connection"
        )));
    }
    github_app::uninstall(&ctx, &c).await.map_err(invalid)?;
    ctx.db
        .exec("DELETE FROM git_connections WHERE id=?1", [&id])?;
    ok()
}

#[derive(Deserialize)]
pub struct Search {
    #[serde(default)]
    q: String,
}

pub async fn repositories(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Query(s): Query<Search>,
) -> ApiResult {
    Ok(Json(
        git::repositories(&ctx, &id, &s.q)
            .await
            .map_err(invalid)?
            .into(),
    ))
}

#[derive(Deserialize)]
pub struct DetectBody {
    source: Source,
}

pub async fn detect(State(ctx): State<Ctx>, Json(b): Json<DetectBody>) -> ApiResult {
    let Source::Git { root, .. } = &b.source else {
        return Err(bad("Only repositories can be inspected"));
    };
    let dir = ctx.cfg.path(&format!("builds/detect-{}", util::random(10)));
    let work = async {
        let commit = git::checkout(&ctx, &b.source, None, &dir).await?;
        let path = deploy::build::inside(&dir, root)?;
        let found = tokio::task::spawn_blocking(move || deploy::detect::detect(&path)).await?;
        let mut v = json!(found);
        v["env"] = found
            .env
            .iter()
            .map(|(k, v)| json!({ "key": k, "value": v }))
            .collect::<Vec<_>>()
            .into();
        v["commit"] = json!(commit);
        anyhow::Ok(v)
    };
    let result = work.await;
    let _ = tokio::fs::remove_dir_all(&dir).await;
    Ok(Json(result.map_err(invalid)?))
}

// --- registries ---

pub async fn registries(State(ctx): State<Ctx>) -> ApiResult {
    Ok(Json(
        ctx.db
            .all::<Value>(
                "SELECT id, host, username, created_at FROM registries ORDER BY host",
                [],
            )?
            .into(),
    ))
}

#[derive(Deserialize)]
pub struct RegistryBody {
    host: String,
    username: String,
    password: String,
}

pub async fn create_registry(State(ctx): State<Ctx>, Json(b): Json<RegistryBody>) -> ApiResult {
    let host = b
        .host
        .trim()
        .trim_start_matches("https://")
        .trim_end_matches('/')
        .to_lowercase();
    if host.is_empty()
        || host.contains(['/', ' '])
        || b.username.trim().is_empty()
        || b.password.is_empty()
    {
        return Err(bad(
            "Enter the registry host, a user name and a password or token",
        ));
    }
    ctx.db.exec(
        "INSERT INTO registries VALUES (?1,?2,?3,?4,?5) ON CONFLICT (host) DO UPDATE SET username=?3, password_enc=?4",
        rusqlite::params![util::id("reg"), host, b.username.trim(), ctx.vault.seal(&b.password), util::now()],
    )?;
    ctx.write_registry_auth()?;
    ok()
}

pub async fn delete_registry(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    ctx.db.exec("DELETE FROM registries WHERE id=?1", [&id])?;
    ctx.write_registry_auth()?;
    ok()
}

// --- backup storage ---

pub async fn destinations(State(ctx): State<Ctx>) -> ApiResult {
    Ok(Json(json!(ctx.db.all::<Destination>(
        "SELECT * FROM backup_destinations ORDER BY name",
        []
    )?)))
}

#[derive(Deserialize)]
pub struct DestinationBody {
    name: String,
    endpoint: String,
    #[serde(default)]
    region: String,
    bucket: String,
    #[serde(default)]
    prefix: String,
    access_key: String,
    secret_key: String,
}

pub async fn create_destination(
    State(ctx): State<Ctx>,
    Json(b): Json<DestinationBody>,
) -> ApiResult {
    let endpoint = b.endpoint.trim().trim_end_matches('/').to_string();
    if !(endpoint.starts_with("https://") || endpoint.starts_with("http://"))
        || b.bucket.trim().is_empty()
    {
        return Err(bad(
            "Enter the endpoint, starting with https://, and the bucket name",
        ));
    }
    let d = Destination {
        id: util::id("dst"),
        name: if b.name.trim().is_empty() {
            b.bucket.trim().into()
        } else {
            b.name.trim().into()
        },
        endpoint,
        region: if b.region.trim().is_empty() {
            "us-east-1".into()
        } else {
            b.region.trim().into()
        },
        bucket: b.bucket.trim().into(),
        prefix: b.prefix.trim().trim_matches('/').into(),
        access_key: b.access_key.trim().into(),
        secret_key_enc: ctx.vault.seal(b.secret_key.trim()),
        created_at: util::now(),
    };
    s3::verify(&ctx, &d).await.map_err(invalid)?;
    ctx.db.exec(
        "INSERT INTO backup_destinations VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        rusqlite::params![
            d.id,
            d.name,
            d.endpoint,
            d.region,
            d.bucket,
            d.prefix,
            d.access_key,
            d.secret_key_enc,
            d.created_at
        ],
    )?;
    Ok(Json(json!(d)))
}

pub async fn delete_destination(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    if ctx
        .db
        .scalar::<i64>(
            "SELECT count(*) FROM backups WHERE destination_id=?1",
            [&id],
        )?
        .unwrap_or(0)
        > 0
    {
        return Err(conflict(
            "Backups are still stored here. Delete them first.",
        ));
    }
    ctx.db
        .exec("DELETE FROM backup_destinations WHERE id=?1", [&id])?;
    ok()
}

// --- settings ---

const SETTINGS: [&str; 3] = ["dashboard_domain", "base_domain", "acme_email"];

pub async fn settings(State(ctx): State<Ctx>) -> ApiResult {
    let mut v = json!({ "version": crate::update::VERSION, "dashboard_url": ctx.dashboard_url() });
    for key in SETTINGS {
        v[key] = ctx.db.setting(key).unwrap_or_default().into();
    }
    Ok(Json(v))
}

pub async fn update_settings(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<Value>,
) -> ApiResult {
    for key in SETTINGS {
        let Some(value) = b[key].as_str() else {
            continue;
        };
        let value = value.trim().to_lowercase();
        let value = value
            .trim_start_matches("https://")
            .trim_start_matches("*.")
            .trim_end_matches('/');
        if !value.is_empty() {
            if key == "acme_email" && !value.contains('@') {
                return Err(bad("Enter a valid email address"));
            }
            if key != "acme_email" && !util::valid_host(value) {
                return Err(bad(format!("“{value}” is not a valid domain")));
            }
            if key == "dashboard_domain"
                && ctx
                    .db
                    .scalar::<i64>("SELECT 1 FROM domains WHERE host=?1", [value])?
                    .is_some()
            {
                return Err(conflict("This domain already belongs to a service"));
            }
        }
        ctx.db.set_setting(key, value)?;
    }
    for s in ctx
        .db
        .all::<Server>("SELECT * FROM servers WHERE status='online'", [])?
    {
        proxy::sync(&ctx, &s.id).await?;
    }
    if b["dashboard_domain"].is_string() {
        let ctx = ctx.clone();
        tokio::spawn(async move { github_app::update_hooks(&ctx).await });
    }
    ctx.activity(
        &auth.user.name,
        "settings.changed",
        "Instance settings were changed",
        None,
        None,
    );
    settings(State(ctx)).await
}
