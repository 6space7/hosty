//! Variables, domains, volumes and backups.
use super::*;
use crate::{backup, deploy::detect::parse_env, models::*, proxy, util};
use axum::extract::{Path, Query};
use axum::Extension;
use serde::Deserialize;

// --- variables ---

#[derive(Deserialize, Clone)]
pub struct VariableInput {
    pub key: String,
    pub value: String,
    #[serde(default)]
    pub target: Option<String>,
}
impl VariableInput {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
            target: None,
        }
    }
    pub fn check(&self) -> ApiResult<()> {
        if !util::valid_env_key(&self.key) {
            return Err(bad(format!(
                "“{}” is not a valid variable name. Use letters, digits and underscores.",
                self.key
            )));
        }
        if self.value.contains('\0') {
            return Err(bad(format!("{} contains an invalid character", self.key)));
        }
        if !["all", "production", "preview"].contains(&self.target.as_deref().unwrap_or("all")) {
            return Err(bad("The target must be all, production or preview"));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
pub struct VariablesBody {
    #[serde(default)]
    variables: Vec<VariableInput>,
    /// Text in .env format, as an alternative to `variables`
    #[serde(default)]
    raw: Option<String>,
}

pub fn upsert(ctx: &Ctx, column: &str, owner: &str, list: &[VariableInput]) -> ApiResult<()> {
    for v in list {
        v.check()?;
    }
    let sealed: Vec<String> = list.iter().map(|v| ctx.vault.seal(&v.value)).collect();
    ctx.db.tx(|tx| {
        for (v, value) in list.iter().zip(&sealed) {
            tx.execute(
                &format!(
                    "INSERT INTO variables (id, {column}, key, value_enc, target, updated_at) VALUES (?1,?2,?3,?4,?5,?6)
                     ON CONFLICT (coalesce(project_id, service_id), key, target) DO UPDATE SET value_enc=?4, updated_at=?6"
                ),
                rusqlite::params![util::id("var"), owner, v.key, value, v.target.as_deref().unwrap_or("all"), util::now()],
            )?;
        }
        Ok(())
    })?;
    Ok(())
}

fn read(ctx: &Ctx, auth: &Auth, column: &str, owner: &str) -> ApiResult {
    let rows: Vec<Value> = ctx.db.all(&format!("SELECT key, value_enc, target, updated_at FROM variables WHERE {column}=?1 ORDER BY key, target"), [owner])?;
    let mut out = Vec::new();
    for mut r in rows {
        let sealed = r.as_object_mut().and_then(|o| o.remove("value_enc"));
        // Viewers and read-only tokens see that a variable exists, not what it contains.
        r["value"] = if auth.can_write() {
            ctx.vault
                .unseal(sealed.as_ref().and_then(Value::as_str).unwrap_or_default())?
                .into()
        } else {
            Value::Null
        };
        out.push(r);
    }
    Ok(Json(out.into()))
}

fn write(ctx: &Ctx, auth: &Auth, column: &str, owner: &str, b: VariablesBody) -> ApiResult {
    let mut list = b.variables;
    if let Some(raw) = b.raw {
        list.extend(
            parse_env(&raw)
                .into_iter()
                .map(|(k, v)| VariableInput::new(k, v)),
        );
    }
    if list.is_empty() {
        return Err(bad("No variables were found"));
    }
    upsert(ctx, column, owner, &list)?;
    let keys: Vec<&str> = list.iter().map(|v| v.key.as_str()).take(3).collect();
    let more = if list.len() > 3 {
        format!(" and {} more", list.len() - 3)
    } else {
        String::new()
    };
    let (project, service) = match column {
        "project_id" => (owner.to_string(), None),
        _ => (super::services::find(ctx, owner)?.project_id, Some(owner)),
    };
    ctx.activity(
        &auth.user.name,
        "variables.changed",
        &format!("Variables {}{more} were changed", keys.join(", ")),
        Some(&project),
        service,
    );
    ok()
}

#[derive(Deserialize)]
pub struct TargetQuery {
    target: Option<String>,
}

fn erase(ctx: &Ctx, column: &str, owner: &str, key: &str, target: Option<String>) -> ApiResult {
    let n = ctx.db.exec(
        &format!(
            "DELETE FROM variables WHERE {column}=?1 AND key=?2 AND (?3 IS NULL OR target=?3)"
        ),
        rusqlite::params![owner, key, target],
    )?;
    if n == 0 {
        Err(not_found("Variable"))
    } else {
        ok()
    }
}

pub async fn variables(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    read(
        &ctx,
        &auth,
        "service_id",
        &super::services::find(&ctx, &id)?.id,
    )
}
pub async fn set_variables(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
    Json(b): Json<VariablesBody>,
) -> ApiResult {
    write(
        &ctx,
        &auth,
        "service_id",
        &super::services::find(&ctx, &id)?.id,
        b,
    )
}
pub async fn delete_variable(
    State(ctx): State<Ctx>,
    Path((id, key)): Path<(String, String)>,
    Query(q): Query<TargetQuery>,
) -> ApiResult {
    erase(&ctx, "service_id", &id, &key, q.target)
}
pub async fn project_variables(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    read(
        &ctx,
        &auth,
        "project_id",
        &super::projects::find(&ctx, &id)?.id,
    )
}
pub async fn set_project_variables(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
    Json(b): Json<VariablesBody>,
) -> ApiResult {
    write(
        &ctx,
        &auth,
        "project_id",
        &super::projects::find(&ctx, &id)?.id,
        b,
    )
}
pub async fn delete_project_variable(
    State(ctx): State<Ctx>,
    Path((id, key)): Path<(String, String)>,
    Query(q): Query<TargetQuery>,
) -> ApiResult {
    erase(
        &ctx,
        "project_id",
        &super::projects::find(&ctx, &id)?.id,
        &key,
        q.target,
    )
}

// --- domains ---

#[derive(Deserialize)]
pub struct DomainBody {
    host: Option<String>,
    tls: Option<String>,
    redirect_to: Option<String>,
    target_service: Option<String>,
    target_port: Option<u16>,
}

fn domain(ctx: &Ctx, id: &str) -> ApiResult<(Domain, Service)> {
    let d: Domain = ctx
        .db
        .one("SELECT * FROM domains WHERE id=?1", [id])?
        .ok_or_else(|| not_found("Domain"))?;
    let s = super::services::find(ctx, &d.service_id)?;
    Ok((d, s))
}

/// Accepts `https://target` or a bare host name.
fn check_redirect(to: Option<String>) -> ApiResult<Option<String>> {
    let Some(to) = to
        .map(|t| t.trim().trim_end_matches('/').to_string())
        .filter(|t| !t.is_empty())
    else {
        return Ok(None);
    };
    let full = if to.contains("://") {
        to
    } else {
        format!("https://{to}")
    };
    let host = full
        .strip_prefix("https://")
        .or(full.strip_prefix("http://"))
        .unwrap_or_default();
    if !util::valid_host(host) {
        return Err(bad(
            "Enter the domain to redirect to, for example example.com",
        ));
    }
    Ok(Some(full))
}

fn check_tls(tls: Option<&str>) -> ApiResult<&str> {
    match tls.unwrap_or("auto") {
        t @ ("auto" | "internal" | "off") => Ok(t),
        _ => Err(bad("tls must be auto, internal or off")),
    }
}

/// Applies proxy changes for services that are live; others pick them up when they deploy.
async fn apply(ctx: &Ctx, s: &Service) -> ApiResult<()> {
    ctx.emit("service", Some(&s.project_id), Some(&s.id), None);
    if s.active_deployment_id.is_some() {
        proxy::sync(ctx, &s.server_id).await?;
    }
    Ok(())
}

pub async fn create_domain(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
    Json(b): Json<DomainBody>,
) -> ApiResult {
    let s = super::services::find(&ctx, &id)?;
    if s.kind == "database" {
        return Err(bad(
            "Databases speak their own protocol and cannot be reached through a web domain",
        ));
    }
    let host = b
        .host
        .unwrap_or_default()
        .trim()
        .trim_end_matches('.')
        .to_lowercase();
    if !util::valid_host(&host) {
        return Err(bad("Enter a domain such as app.example.com"));
    }
    let reserved = ctx.db.setting("dashboard_domain").as_deref() == Some(host.as_str());
    if reserved
        || ctx
            .db
            .scalar::<i64>(
                "SELECT 1 FROM domains WHERE host=?1 UNION SELECT 1 FROM previews WHERE host=?1",
                [&host],
            )?
            .is_some()
    {
        return Err(conflict(format!("{host} is already in use")));
    }
    let tls = check_tls(b.tls.as_deref())?;
    let redirect = check_redirect(b.redirect_to)?;
    // A Compose stack routes new domains to the same service as its existing ones.
    let existing = ctx
        .db
        .domains(&s.id)?
        .into_iter()
        .find(|d| d.target_service.is_some());
    let service = b
        .target_service
        .or(existing.as_ref().and_then(|d| d.target_service.clone()));
    let port = b.target_port.or(existing.and_then(|d| d.target_port));
    let did = util::id("dom");
    ctx.db.exec(
        "INSERT INTO domains (id, service_id, host, tls, redirect_to, target_service, target_port, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
        rusqlite::params![did, s.id, host, tls, redirect, service, port, util::now()],
    )?;
    if let Err(e) = apply(&ctx, &s).await {
        ctx.db.exec("DELETE FROM domains WHERE id=?1", [&did])?;
        return Err(e);
    }
    ctx.activity(
        &auth.user.name,
        "domain.added",
        &format!("{host} was added to {}", s.name),
        Some(&s.project_id),
        Some(&s.id),
    );
    Ok(Json(json!(domain(&ctx, &did)?.0)))
}

pub async fn update_domain(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Json(b): Json<DomainBody>,
) -> ApiResult {
    let (d, s) = domain(&ctx, &id)?;
    let tls = check_tls(b.tls.as_deref().or(Some(&d.tls)))?;
    // An empty string clears the redirect, leaving it out keeps it.
    let redirect = if b.redirect_to.is_some() {
        check_redirect(b.redirect_to)?
    } else {
        d.redirect_to.clone()
    };
    ctx.db.exec(
        "UPDATE domains SET tls=?2, redirect_to=?3, target_service=?4, target_port=?5 WHERE id=?1",
        rusqlite::params![
            id,
            tls,
            redirect,
            b.target_service.or(d.target_service),
            b.target_port.or(d.target_port)
        ],
    )?;
    apply(&ctx, &s).await?;
    Ok(Json(json!(domain(&ctx, &id)?.0)))
}

pub async fn delete_domain(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    let (d, s) = domain(&ctx, &id)?;
    ctx.db.exec("DELETE FROM domains WHERE id=?1", [&id])?;
    apply(&ctx, &s).await?;
    ctx.activity(
        &auth.user.name,
        "domain.removed",
        &format!("{} was removed from {}", d.host, s.name),
        Some(&s.project_id),
        Some(&s.id),
    );
    ok()
}

pub async fn check_domain(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    Ok(Json(
        proxy::check_domain(&ctx, &domain(&ctx, &id)?.0).await?,
    ))
}

pub async fn project_domains(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let p = super::projects::find(&ctx, &id)?;
    let mut out = Vec::new();
    for s in ctx.db.all::<Service>("SELECT * FROM services WHERE project_id=?1 AND desired_state<>'deleting' ORDER BY created_at", [&p.id])? {
        for d in ctx.db.domains(&s.id)? {
            let mut v = json!(d);
            v["service_name"] = s.name.clone().into();
            out.push(v);
        }
    }
    Ok(Json(out.into()))
}

// --- volumes ---

pub fn check_mount(path: &str) -> ApiResult<()> {
    if !path.starts_with('/')
        || path == "/"
        || path.contains([':', '\n'])
        || path.split('/').any(|p| p == "..")
    {
        return Err(bad("The mount path must be absolute, for example /data"));
    }
    Ok(())
}

pub fn insert_volume(ctx: &Ctx, s: &Service, path: &str) -> anyhow::Result<()> {
    let id = util::id("vol");
    let name = format!("{}-{}-{}", ctx.cfg.namespace, s.slug, util::short(&id));
    ctx.db.exec(
        "INSERT INTO volumes VALUES (?1,?2,?3,?4,?5)",
        rusqlite::params![id, s.id, name, path, util::now()],
    )?;
    Ok(())
}

#[derive(Deserialize)]
pub struct VolumeBody {
    mount_path: String,
}

pub async fn create_volume(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Json(b): Json<VolumeBody>,
) -> ApiResult {
    let s = super::services::find(&ctx, &id)?;
    if s.kind != "app" {
        return Err(bad("Volumes of this service are managed for you"));
    }
    let path = b.mount_path.trim().trim_end_matches('/');
    check_mount(path)?;
    if ctx.db.volumes(&s.id)?.iter().any(|v| v.mount_path == path) {
        return Err(conflict("There is already a volume at this path"));
    }
    insert_volume(&ctx, &s, path)?;
    ctx.emit("service", Some(&s.project_id), Some(&s.id), None);
    ok()
}

pub async fn delete_volume(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let v: Volume = ctx
        .db
        .one("SELECT * FROM volumes WHERE id=?1", [&id])?
        .ok_or_else(|| not_found("Volume"))?;
    let s = super::services::find(&ctx, &v.service_id)?;
    if s.kind != "app" {
        return Err(bad("Volumes of this service are managed for you"));
    }
    let docker = ctx.docker_of(&s)?;
    match docker.remove_volume(&v.name).await {
        Err(e) if crate::docker::is_status(&e, 409) => {
            return Err(conflict("The volume is in use. Stop the service first."))
        }
        r => r?,
    }
    ctx.db.exec("DELETE FROM volumes WHERE id=?1", [&id])?;
    ctx.emit("service", Some(&s.project_id), Some(&s.id), None);
    ok()
}

// --- backups ---

fn find_backup(ctx: &Ctx, id: &str) -> ApiResult<(Backup, Service)> {
    let b: Backup = ctx
        .db
        .one("SELECT * FROM backups WHERE id=?1", [id])?
        .ok_or_else(|| not_found("Backup"))?;
    let s = super::services::find(ctx, &b.service_id)?;
    Ok((b, s))
}

pub async fn backups(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    Ok(Json(json!(ctx.db.all::<Backup>(
        "SELECT * FROM backups WHERE service_id=?1 ORDER BY created_at DESC LIMIT 100",
        [&id]
    )?)))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct BackupBody {
    destination_id: Option<String>,
}

fn check_destination(ctx: &Ctx, id: Option<&str>) -> ApiResult<()> {
    match id {
        Some(id)
            if ctx
                .db
                .scalar::<i64>("SELECT 1 FROM backup_destinations WHERE id=?1", [id])?
                .is_none() =>
        {
            Err(not_found("Backup storage"))
        }
        _ => Ok(()),
    }
}

pub async fn create_backup(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
    body: bytes::Bytes,
) -> ApiResult {
    let b: BackupBody = if body.is_empty() {
        Default::default()
    } else {
        serde_json::from_slice(&body).map_err(bad)?
    };
    let s = super::services::find(&ctx, &id)?;
    if s.active_deployment_id.is_none() {
        return Err(bad("This service has not been deployed yet"));
    }
    if s.kind == "app" && ctx.db.volumes(&s.id)?.is_empty() {
        return Err(bad(
            "There is nothing to back up: this application has no volumes",
        ));
    }
    check_destination(&ctx, b.destination_id.as_deref())?;
    let backup = backup::request(&ctx, &s, "manual", b.destination_id.as_deref())?;
    ctx.activity(
        &auth.user.name,
        "backup.started",
        &format!("Backup of {} was started", s.name),
        Some(&s.project_id),
        Some(&s.id),
    );
    Ok(Json(json!(backup)))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct RestoreBody {
    skip_safety_backup: bool,
}

pub async fn restore(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
    body: bytes::Bytes,
) -> ApiResult {
    let r: RestoreBody = if body.is_empty() {
        Default::default()
    } else {
        serde_json::from_slice(&body).map_err(bad)?
    };
    let (b, s) = find_backup(&ctx, &id)?;
    if b.status != "ready" {
        return Err(conflict("Only completed backups can be restored"));
    }
    let job = backup::RestoreJob {
        backup_id: b.id,
        skip_safety_backup: r.skip_safety_backup,
    };
    crate::jobs::enqueue(&ctx, "restore", &json!(job).to_string(), &s.id, 1)?;
    ctx.activity(
        &auth.user.name,
        "backup.restoring",
        &format!("Restoring {} from a backup", s.name),
        Some(&s.project_id),
        Some(&s.id),
    );
    ok()
}

pub async fn download(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult<Response> {
    auth.may_read_secrets()?;
    let (b, _) = find_backup(&ctx, &id)?;
    let file = tokio::fs::File::open(backup::local_path(&ctx, &b))
        .await
        .map_err(|_| bad("This backup is kept in external storage"))?;
    let headers = [
        (header::CONTENT_TYPE, "application/octet-stream".to_string()),
        (
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"{}\"", b.file),
        ),
        (header::CONTENT_LENGTH, b.size.unwrap_or(0).to_string()),
    ];
    Ok((
        headers,
        Body::from_stream(tokio_util::io::ReaderStream::new(file)),
    )
        .into_response())
}

pub async fn delete_backup(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let (b, s) = find_backup(&ctx, &id)?;
    if matches!(b.status.as_str(), "queued" | "running") {
        return Err(conflict("This backup is still running"));
    }
    backup::delete(&ctx, &b).await?;
    ctx.emit("backup", Some(&s.project_id), Some(&s.id), None);
    ok()
}

pub async fn schedule(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let row: Option<Value> = ctx.db.one(
        "SELECT cron, keep, destination_id, enabled FROM backup_schedules WHERE service_id=?1",
        [&id],
    )?;
    Ok(Json(match row {
        Some(mut r) => {
            r["enabled"] = (r["enabled"] == 1).into();
            r
        }
        None => json!({ "cron": "0 3 * * *", "keep": 7, "destination_id": null, "enabled": false }),
    }))
}

#[derive(Deserialize)]
pub struct ScheduleBody {
    cron: String,
    keep: i64,
    destination_id: Option<String>,
    enabled: bool,
}

pub async fn set_schedule(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Json(b): Json<ScheduleBody>,
) -> ApiResult {
    let s = super::services::find(&ctx, &id)?;
    util::Cron::parse(&b.cron).map_err(bad)?;
    if !(1..=365).contains(&b.keep) {
        return Err(bad("Keep between 1 and 365 backups"));
    }
    check_destination(&ctx, b.destination_id.as_deref())?;
    ctx.db.exec(
        "INSERT INTO backup_schedules (service_id, cron, keep, destination_id, enabled, last_run_at) VALUES (?1,?2,?3,?4,?5,?6)
         ON CONFLICT (service_id) DO UPDATE SET cron=?2, keep=?3, destination_id=?4, enabled=?5, last_run_at=?6",
        rusqlite::params![s.id, b.cron.trim(), b.keep, b.destination_id, b.enabled, util::now()],
    )?;
    ok()
}
