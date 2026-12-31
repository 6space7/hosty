//! Applications, databases and Compose stacks.
use super::*;
use crate::{deploy, engines as eng, models::*, servers, templates as tpl, util};
use axum::extract::{Path, Query};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::Extension;
use futures_util::Stream;
use serde::Deserialize;

pub fn find(ctx: &Ctx, id: &str) -> ApiResult<Service> {
    ctx.db
        .service(id)?
        .filter(|s| s.desired_state != "deleting")
        .ok_or_else(|| not_found("Service"))
}

/// What a reader may see of a service: a login written into the repository address is left out
/// for those who could not have typed it.
pub fn view_for(ctx: &Ctx, s: &Service, auth: &Auth) -> ApiResult<Value> {
    let mut v = view(ctx, s)?;
    if !auth.can_write() {
        if let Some(url) = v["config"]["source"]["url"].as_str() {
            v["config"]["source"]["url"] = crate::git::without_login(url).into();
        }
    }
    Ok(v)
}

pub fn view(ctx: &Ctx, s: &Service) -> ApiResult<Value> {
    let mut v = json!(s);
    let project = ctx.db.project(&s.project_id)?;
    v["project"] = json!(project.map(|p| json!({ "id": p.id, "name": p.name, "slug": p.slug })));
    v["server_name"] = ctx
        .db
        .scalar::<String>("SELECT name FROM servers WHERE id=?1", [&s.server_id])?
        .into();
    v["url"] = ctx.db.primary_url(&s.id)?.into();
    v["domains"] = json!(ctx.db.domains(&s.id)?);
    v["volumes"] = json!(ctx.db.volumes(&s.id)?);
    v["latest_deployment"] = super::deployments::rows(
        ctx,
        "d.service_id=?1 AND d.preview_id IS NULL ORDER BY d.created_at DESC LIMIT 1",
        [&s.id],
    )?
    .pop()
    .into();
    v["health"] = match ctx.health.lock().unwrap().get(&s.id) {
        Some(h) => json!(h),
        None if s.desired_state == "stopped" => json!({ "state": "stopped" }),
        None if s.active_deployment_id.is_none() => json!({ "state": "new" }),
        None => json!({ "state": "unknown" }),
    };
    v["usage"] = ctx
        .db
        .one::<Value>(
            "SELECT * FROM metrics WHERE subject=?1 ORDER BY ts DESC LIMIT 1",
            [&s.id],
        )?
        .into();
    v["webhook"] = json!(s.webhook_id.is_some());
    Ok(v)
}

pub async fn list(State(ctx): State<Ctx>, Extension(auth): Extension<Auth>) -> ApiResult {
    let hidden = teams::hidden(&ctx, &auth)?;
    let all: Vec<Service> = ctx.db.all(
        "SELECT * FROM services WHERE desired_state<>'deleting' ORDER BY created_at",
        [],
    )?;
    Ok(Json(
        all.iter()
            .filter(|s| !hidden.contains(&s.project_id))
            .map(|s| view_for(&ctx, s, &auth))
            .collect::<ApiResult<Vec<_>>>()?
            .into(),
    ))
}

pub async fn get_one(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    Ok(Json(view_for(&ctx, &find(&ctx, &id)?, &auth)?))
}

pub async fn templates() -> ApiResult {
    Ok(Json(json!(tpl::all())))
}

pub async fn engines() -> ApiResult {
    let list = eng::ENGINES.iter().map(|e| json!({ "id": e.id, "name": e.name, "description": e.description, "versions": e.versions, "url_key": e.url_key() }));
    Ok(Json(list.collect::<Vec<_>>().into()))
}

fn validate(c: &ServiceConfig) -> ApiResult<()> {
    match &c.source {
        Source::Git { url, .. } => crate::git::validate_url(url).map_err(invalid)?,
        Source::Image { image }
            if image.trim().is_empty() || image.contains(char::is_whitespace) =>
        {
            return Err(bad("Enter an image name such as nginx:1.27"))
        }
        _ => {}
    }
    if c.port == Some(0) || c.public_port == Some(0) {
        return Err(bad("Ports must be between 1 and 65535"));
    }
    if !(1..=20).contains(&c.replicas) {
        return Err(bad("Replicas must be between 1 and 20"));
    }
    if c.memory_mb.is_some_and(|m| m < 16) {
        return Err(bad("The memory limit must be at least 16 MB"));
    }
    if c.cpus.is_some_and(|n| !(0.05..=256.0).contains(&n)) {
        return Err(bad("The CPU limit must be at least 0.05"));
    }
    if c.health_path
        .as_deref()
        .is_some_and(|p| !p.is_empty() && (!p.starts_with('/') || p.contains(char::is_whitespace)))
    {
        return Err(bad("The health check path must start with /"));
    }
    if c.strategy == Strategy::Rolling && c.public_port.is_some() {
        return Err(bad("Rolling deployments are not possible with a public port, because two containers cannot share it"));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct NewService {
    name: Option<String>,
    #[serde(default)]
    kind: String,
    server_id: Option<String>,
    #[serde(default)]
    config: ServiceConfig,
    #[serde(default)]
    variables: Vec<super::data::VariableInput>,
    #[serde(default)]
    volumes: Vec<String>,
    engine: Option<String>,
    version: Option<String>,
    template: Option<String>,
    deploy: Option<bool>,
}

pub async fn create(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(project): Path<String>,
    Json(b): Json<NewService>,
) -> ApiResult {
    let project = super::projects::find(&ctx, &project)?;
    let server: Server = match &b.server_id {
        Some(id) => ctx.db.server(id)?.ok_or_else(|| not_found("Server"))?,
        None => servers::register_local(&ctx)?,
    };
    let mut config = b.config;
    let mut variables = b.variables;
    let mut volumes = b.volumes;
    let mut name = b
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty());
    let mut target = None;
    let mut kind = b.kind.as_str();
    if let Some(id) = &b.engine {
        kind = "database";
        let engine = eng::find(id).ok_or_else(|| bad("Unknown database engine"))?;
        let version = b
            .version
            .clone()
            .unwrap_or_else(|| engine.versions[0].into());
        if !engine.versions.contains(&version.as_str()) {
            return Err(bad(format!("{} {version} is not available", engine.name)));
        }
        config = ServiceConfig {
            source: Source::Image {
                image: format!("{}:{version}", engine.image),
            },
            engine: Some(id.clone()),
            port: Some(engine.port),
            http: false,
            auto_deploy: false,
            health_timeout: 180,
            memory_mb: config.memory_mb,
            cpus: config.cpus,
            public_port: config.public_port,
            ..Default::default()
        };
        volumes = vec![engine.mount_for(&version).into()];
        variables = engine
            .credentials()
            .into_iter()
            .map(|(k, v)| super::data::VariableInput::new(k, v))
            .collect();
        name.get_or_insert_with(|| engine.id.into());
    } else if let Some(id) = &b.template {
        kind = "compose";
        let t = tpl::get(id)?.ok_or_else(|| not_found("Template"))?;
        for v in &t.variables {
            if !variables.iter().any(|i| i.key == v.key) {
                variables.push(super::data::VariableInput::new(&v.key, v.initial()));
            }
        }
        config = ServiceConfig {
            source: Source::Inline,
            compose: Some(t.compose),
            template: Some(id.clone()),
            port: Some(t.port),
            auto_deploy: false,
            health_timeout: 300,
            ..Default::default()
        };
        target = Some((t.service, t.port));
        name.get_or_insert(t.name);
    } else if kind == "compose" {
        if config.source == Source::Inline
            && config
                .compose
                .as_deref()
                .is_none_or(|c| c.trim().is_empty())
        {
            return Err(bad("Paste a Compose file or choose a repository"));
        }
    } else {
        kind = "app";
        if config.source == Source::Inline {
            return Err(bad("Choose a repository, an image or `upload` as source"));
        }
    }
    validate(&config)?;
    for path in &volumes {
        super::data::check_mount(path)?;
    }
    for v in &variables {
        v.check()?;
    }
    let name = name.unwrap_or_else(|| match &config.source {
        Source::Git { url, .. } => url
            .trim_end_matches('/')
            .trim_end_matches(".git")
            .rsplit(['/', ':'])
            .next()
            .unwrap_or("app")
            .into(),
        Source::Image { image } => crate::docker::split_reference(image)
            .0
            .rsplit('/')
            .next()
            .unwrap_or("app")
            .into(),
        _ => project.name.clone(),
    });
    let base = util::slugify(&name);
    let mut slug = base.clone();
    let mut n = 2;
    // `shared` is reserved for references to project variables.
    while slug == "shared"
        || ctx
            .db
            .scalar::<i64>(
                "SELECT 1 FROM services WHERE project_id=?1 AND slug=?2",
                [&project.id, &slug],
            )?
            .is_some()
    {
        slug = format!("{base}-{n}");
        n += 1;
    }
    let id = util::id("svc");
    let secret = ctx.vault.seal(&util::random(40));
    ctx.db.exec(
        "INSERT INTO services (id, project_id, server_id, name, slug, kind, config, webhook_secret_enc, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        rusqlite::params![id, project.id, server.id, name, slug, kind, serde_json::to_string(&config).map_err(bad)?, secret, util::now()],
    )?;
    let service = find(&ctx, &id)?;
    super::data::upsert(&ctx, "service_id", &id, &variables)?;
    for path in &volumes {
        super::data::insert_volume(&ctx, &service, path)?;
    }
    if (kind == "app" && config.http) || target.is_some() {
        deploy::add_generated_domain(
            &ctx,
            &service,
            &server,
            target.as_ref().map(|(s, p)| (s.as_str(), *p)),
        )?;
    }
    ctx.activity(
        &auth.user.name,
        "service.created",
        &format!("{name} was added to {}", project.name),
        Some(&project.id),
        Some(&id),
    );
    ctx.emit("project", Some(&project.id), Some(&id), None);

    let mut warning = None;
    if matches!(config.source, Source::Git { .. }) && (config.auto_deploy || config.previews) {
        if let Err(e) = crate::git::create_webhook(&ctx, &service).await {
            warning = Some(format!(
                "Automatic deployments are off because the webhook could not be created: {e:#}"
            ));
        }
    }
    if b.deploy.unwrap_or(true) && config.source != Source::Upload {
        deploy::request(
            &ctx,
            &service,
            NewDeployment {
                trigger: "manual",
                created_by: Some(auth.user.name),
                ..Default::default()
            },
        )?;
    }
    let mut v = view(&ctx, &find(&ctx, &id)?)?;
    v["warning"] = warning.into();
    Ok(Json(v))
}

#[derive(Deserialize)]
pub struct Update {
    name: Option<String>,
    config: Option<Value>,
}

pub async fn update(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Json(b): Json<Update>,
) -> ApiResult {
    let service = find(&ctx, &id)?;
    if let Some(patch) = b.config {
        let Some(patch) = patch.as_object() else {
            return Err(bad("config must be an object"));
        };
        let mut merged = json!(service.config);
        for (k, v) in patch {
            merged[k] = v.clone();
        }
        let config: ServiceConfig = serde_json::from_value(merged)
            .map_err(|e| bad(format!("Invalid configuration: {e}")))?;
        validate(&config)?;
        if service.kind == "database" && config.source != service.config.source {
            let repo = |s: &Source| {
                if let Source::Image { image } = s {
                    crate::docker::split_reference(image).0.to_string()
                } else {
                    String::new()
                }
            };
            if repo(&config.source) != repo(&service.config.source) {
                return Err(bad("A database cannot switch to a different engine"));
            }
        }
        ctx.db.exec(
            "UPDATE services SET config=?2 WHERE id=?1",
            [&id, &json!(config).to_string()],
        )?;
        let wanted = config.auto_deploy || config.previews;
        if wanted && service.webhook_id.is_none() {
            let service = find(&ctx, &id)?;
            crate::git::create_webhook(&ctx, &service)
                .await
                .map_err(invalid)?;
        }
    }
    if let Some(name) = b
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
    {
        ctx.db
            .exec("UPDATE services SET name=?2 WHERE id=?1", [&id, &name])?;
    }
    ctx.emit("service", Some(&service.project_id), Some(&id), None);
    Ok(Json(view(&ctx, &find(&ctx, &id)?)?)) // only those who may change it get here
}

pub fn queue_delete(ctx: &Ctx, s: &Service) -> ApiResult<()> {
    ctx.db.exec(
        "UPDATE services SET desired_state='deleting' WHERE id=?1",
        [&s.id],
    )?;
    let open: Vec<Deployment> = ctx.db.all(
        "SELECT * FROM deployments WHERE service_id=?1 AND finished_at IS NULL",
        [&s.id],
    )?;
    for d in &open {
        deploy::cancel(ctx, d)?;
    }
    super::projects::queue(ctx, "delete_service", &s.id, &s.id)
}

pub async fn remove(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    let s = find(&ctx, &id)?;
    queue_delete(&ctx, &s)?;
    ctx.activity(
        &auth.user.name,
        "service.deleting",
        &format!("{} is being deleted", s.name),
        Some(&s.project_id),
        None,
    );
    ctx.emit("project", Some(&s.project_id), Some(&id), None);
    ok()
}

async fn act(ctx: Ctx, auth: Auth, id: String, action: &'static str, past: &str) -> ApiResult {
    let s = find(&ctx, &id)?;
    deploy::set_running(&ctx, &s, action)
        .await
        .map_err(invalid)?;
    ctx.activity(
        &auth.user.name,
        &format!("service.{action}"),
        &format!("{} was {past}", s.name),
        Some(&s.project_id),
        Some(&s.id),
    );
    ok()
}
pub async fn start(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    act(ctx, auth, id, "start", "started").await
}
pub async fn stop(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    act(ctx, auth, id, "stop", "stopped").await
}
pub async fn restart(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    act(ctx, auth, id, "restart", "restarted").await
}

pub async fn containers(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let list = deploy::containers(&ctx, &find(&ctx, &id)?, false).await?;
    let view = |c: &Value| {
        json!({ "id": c["Id"].as_str().map(|i| &i[..12]), "name": c["Names"][0].as_str().map(|n| n.trim_start_matches('/')), "image": c["Image"],
                "state": c["State"], "status": c["Status"], "service": c["Labels"]["com.docker.compose.service"], "preview": c["Labels"]["hosty.preview"] })
    };
    Ok(Json(list.iter().map(view).collect::<Vec<_>>().into()))
}

pub async fn connection(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    auth.may_read_secrets()?;
    let s = find(&ctx, &id)?;
    let engine = s
        .config
        .engine
        .as_deref()
        .and_then(eng::find)
        .ok_or_else(|| bad("This service is not a database"))?;
    let vars = deploy::env::resolve(&ctx, &s, "production")?;
    let host = ctx.server_of(&s)?.host;
    Ok(Json(json!({
        "engine": engine.name, "host": s.slug, "port": engine.port, "variables": vars, "url_key": engine.url_key(),
        "internal_url": engine.url(&vars, &s.slug, engine.port),
        "public_url": s.config.public_port.map(|p| engine.url(&vars, &host, p)),
        "reference": format!("${{{{{}.{}}}}}", s.slug, engine.url_key()),
    })))
}

#[derive(Deserialize)]
pub struct LogQuery {
    tail: Option<u32>,
    /// Container name; all containers when omitted
    container: Option<String>,
}

type Lines = tokio::sync::mpsc::Receiver<(String, crate::docker::LogLine)>;

async fn open_logs(ctx: &Ctx, id: &str, q: &LogQuery, follow: bool) -> ApiResult<Lines> {
    let s = find(ctx, id)?;
    let docker = ctx.docker_of(&s)?;
    let (tx, rx) = tokio::sync::mpsc::channel(256);
    for c in deploy::containers(ctx, &s, q.container.is_none()).await? {
        let name = c["Names"][0]
            .as_str()
            .unwrap_or_default()
            .trim_start_matches('/')
            .to_string();
        if q.container.as_ref().is_some_and(|want| *want != name) {
            continue;
        }
        let mut lines = docker
            .logs(
                &name,
                &q.tail.unwrap_or(200).min(5000).to_string(),
                None,
                follow,
            )
            .await?;
        let tx = tx.clone();
        tokio::spawn(async move {
            while let Some(line) = lines.recv().await {
                if tx.send((name.clone(), line)).await.is_err() {
                    break;
                }
            }
        });
    }
    Ok(rx)
}

fn log_json((container, l): (String, crate::docker::LogLine)) -> Value {
    json!({ "ts": l.ts, "container": container, "stderr": l.stderr, "text": l.text })
}

pub async fn logs(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Query(q): Query<LogQuery>,
) -> ApiResult {
    let mut rx = open_logs(&ctx, &id, &q, false).await?;
    let mut out = Vec::new();
    while let Some(line) = rx.recv().await {
        out.push(log_json(line));
    }
    out.sort_by(|a, b| a["ts"].as_str().cmp(&b["ts"].as_str()));
    Ok(Json(out.into()))
}

pub async fn stream_logs(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Query(q): Query<LogQuery>,
) -> ApiResult<Sse<impl Stream<Item = Result<SseEvent, std::convert::Infallible>>>> {
    let rx = open_logs(&ctx, &id, &q, true).await?;
    let shutdown = ctx.shutdown.clone();
    let stream = futures_util::stream::unfold(rx, move |mut rx| {
        let shutdown = shutdown.clone();
        async move {
            let line = tokio::select! {
                l = rx.recv() => l?,
                _ = shutdown.cancelled() => return None,
            };
            Some((Ok(SseEvent::default().data(log_json(line).to_string())), rx))
        }
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

#[derive(Deserialize)]
pub struct Range {
    #[serde(default)]
    range: String,
}

pub async fn metrics(
    State(ctx): State<Ctx>,
    Path(subject): Path<String>,
    Query(q): Query<Range>,
) -> ApiResult {
    const MIN: i64 = 60_000;
    let (span, step) = match q.range.as_str() {
        "6h" => (360 * MIN, 2 * MIN),
        "24h" => (1440 * MIN, 10 * MIN),
        "7d" => (7 * 1440 * MIN, 60 * MIN),
        _ => (60 * MIN, MIN / 2),
    };
    let points: Vec<Value> = ctx.db.all(
        // A project's use is the sum of its services'.
        "SELECT ts, sum(cpu) AS cpu, sum(mem) AS mem, sum(mem_limit) AS mem_limit, sum(rx) AS rx, sum(tx) AS tx, sum(disk) AS disk,
                sum(disk_total) AS disk_total, sum(cpu_sys) AS cpu_sys, sum(load1) AS load1, sum(load5) AS load5, sum(load15) AS load15, sum(io) AS io
           FROM (SELECT ts/?2*?2 AS ts, avg(cpu) AS cpu, CAST(avg(mem) AS INTEGER) AS mem, max(mem_limit) AS mem_limit, avg(rx) AS rx, avg(tx) AS tx,
                        max(disk) AS disk, max(disk_total) AS disk_total, avg(cpu_sys) AS cpu_sys, avg(load1) AS load1, avg(load5) AS load5,
                        avg(load15) AS load15, avg(io) AS io
                   FROM metrics WHERE subject IN (SELECT ?1 UNION ALL SELECT id FROM services WHERE project_id=?1) AND ts>=?3
                  GROUP BY subject, ts/?2)
          GROUP BY ts ORDER BY ts",
        rusqlite::params![subject, step, util::now() - span],
    )?;
    Ok(Json(
        json!({ "step": step, "span": span, "points": points }),
    ))
}
