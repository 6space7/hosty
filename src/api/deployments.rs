//! Deployments, their logs, previews and incoming webhooks.
use super::*;
use crate::{deploy, git, github_app, models::*, util};
use axum::extract::{Path, Query};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::Extension;
use bytes::Bytes;
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncSeekExt, AsyncWriteExt};

/// Deployments joined with the names a list needs. `filter` is SQL following WHERE.
pub fn rows(ctx: &Ctx, filter: &str, params: impl rusqlite::Params) -> anyhow::Result<Vec<Value>> {
    let mut rows: Vec<Value> = ctx.db.all(
        &format!(
            "SELECT d.id, d.service_id, d.preview_id, d.status, d.trigger, d.created_by, d.branch, d.commit_sha, d.commit_message, d.commit_author,
                    d.image, d.port, d.source_deployment_id, d.error, d.created_at, d.started_at, d.finished_at,
                    d.snapshot_enc IS NOT NULL AS has_snapshot, s.name AS service_name, s.kind AS service_kind,
                    p.id AS project_id, p.name AS project_name, p.slug AS project_slug, v.number AS preview_number, v.url AS preview_url,
                    d.id IN (coalesce(s.active_deployment_id,''), coalesce(v.active_deployment_id,'')) AS active
               FROM deployments d JOIN services s ON s.id=d.service_id JOIN projects p ON p.id=s.project_id LEFT JOIN previews v ON v.id=d.preview_id
              WHERE {filter}"
        ),
        params,
    )?;
    for r in &mut rows {
        r["active"] = (r["active"] == 1).into();
        // Rolling back makes sense for an earlier successful production release that is still retained.
        r["can_rollback"] = (r["has_snapshot"] == 1
            && r["status"] == "ready"
            && r["active"] == false
            && r["preview_id"].is_null()
            && r["service_kind"] != "database")
            .into();
        r.as_object_mut().map(|o| o.remove("has_snapshot"));
    }
    Ok(rows)
}

fn find(ctx: &Ctx, id: &str) -> ApiResult<(Deployment, Service)> {
    let d = ctx
        .db
        .deployment(id)?
        .ok_or_else(|| not_found("Deployment"))?;
    let s = super::services::find(ctx, &d.service_id)?;
    Ok((d, s))
}

pub async fn of_service(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    Ok(Json(
        rows(
            &ctx,
            "d.service_id=?1 ORDER BY d.created_at DESC LIMIT 100",
            [&id],
        )?
        .into(),
    ))
}
pub async fn of_project(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let p = super::projects::find(&ctx, &id)?;
    Ok(Json(
        rows(
            &ctx,
            "p.id=?1 ORDER BY d.created_at DESC LIMIT 100",
            [&p.id],
        )?
        .into(),
    ))
}
pub async fn get_one(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let mut d = rows(&ctx, "d.id=?1", [&id])?
        .pop()
        .ok_or_else(|| not_found("Deployment"))?;
    d["url"] = match d["preview_url"].as_str() {
        Some(u) => Some(u.to_string()),
        None => ctx
            .db
            .primary_url(d["service_id"].as_str().unwrap_or_default())?,
    }
    .into();
    Ok(Json(d))
}

fn created(ctx: &Ctx, d: Deployment) -> ApiResult {
    Ok(Json(
        rows(ctx, "d.id=?1", [&d.id])?
            .pop()
            .ok_or_else(|| not_found("Deployment"))?,
    ))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct DeployBody {
    branch: Option<String>,
    commit: Option<String>,
    /// Skip the build and restart the current image with current settings and variables
    reuse_image: bool,
}

pub async fn deploy(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
    body: Bytes,
) -> ApiResult {
    let b: DeployBody = if body.is_empty() {
        Default::default()
    } else {
        serde_json::from_slice(&body).map_err(bad)?
    };
    let s = super::services::find(&ctx, &id)?;
    let active = s
        .active_deployment_id
        .as_deref()
        .map(|a| ctx.db.deployment(a))
        .transpose()?
        .flatten();
    let mut new = NewDeployment {
        trigger: "manual",
        created_by: Some(auth.user.name),
        branch: b.branch,
        commit_sha: b.commit,
        ..Default::default()
    };
    // Uploaded sources are gone after the build, so the image is all there is to deploy again.
    if b.reuse_image || s.config.source == Source::Upload {
        let a = active.ok_or_else(|| match s.config.source {
            Source::Upload => {
                bad("Run `hosty up` in the application's directory to deploy it for the first time")
            }
            _ => bad("This service has not been deployed yet"),
        })?;
        new = NewDeployment {
            trigger: "redeploy",
            image: a.image,
            branch: a.branch,
            commit_sha: a.commit_sha,
            commit_message: a.commit_message,
            commit_author: a.commit_author,
            source_deployment_id: Some(a.id),
            ..new
        };
    }
    let d = deploy::request(&ctx, &s, new)?;
    created(&ctx, d)
}

pub async fn upload(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
    body: Body,
) -> ApiResult {
    const LIMIT: u64 = 1 << 30;
    let s = super::services::find(&ctx, &id)?;
    if s.config.source != Source::Upload {
        return Err(bad(
            "This service is deployed from a repository or image, not from uploads",
        ));
    }
    let tmp = ctx.cfg.path(&format!("uploads/tmp-{}", util::random(12)));
    let receive = async {
        let mut file = tokio::fs::File::create(&tmp).await.map_err(bad)?;
        let mut stream = body.into_data_stream();
        let mut size = 0;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(bad)?;
            size += chunk.len() as u64;
            if size > LIMIT {
                return Err(ApiError(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    "The archive is larger than 1 GB".into(),
                ));
            }
            file.write_all(&chunk).await.map_err(bad)?;
        }
        file.flush().await.map_err(bad)
    };
    if let Err(e) = receive.await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(e);
    }
    // The archive must be in place before the job can run.
    let d = ctx.db.create_deployment(
        &s.id,
        NewDeployment {
            trigger: "upload",
            created_by: Some(auth.user.name),
            ..Default::default()
        },
    )?;
    tokio::fs::rename(
        &tmp,
        ctx.cfg.path(&format!("uploads/{}.tgz", util::short(&d.id))),
    )
    .await
    .map_err(bad)?;
    crate::jobs::enqueue(&ctx, "deploy", &d.id, &s.id, 1)?;
    ctx.emit("deployment", Some(&s.project_id), Some(&s.id), Some(&d.id));
    created(&ctx, d)
}

pub async fn cancel(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let (d, _) = find(&ctx, &id)?;
    if deploy::cancel(&ctx, &d)? {
        ok()
    } else {
        Err(conflict("This deployment can no longer be canceled"))
    }
}

pub async fn redeploy(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    let (d, s) = find(&ctx, &id)?;
    let upload = s.config.source == Source::Upload;
    if upload && d.image.is_none() {
        return Err(bad(
            "The uploaded source is not kept. Run `hosty up` again.",
        ));
    }
    let new = NewDeployment {
        trigger: "redeploy",
        created_by: Some(auth.user.name),
        preview_id: d.preview_id,
        image: d.image.filter(|_| upload),
        branch: d.branch,
        commit_sha: d.commit_sha,
        commit_message: d.commit_message,
        commit_author: d.commit_author,
        source_deployment_id: Some(d.id),
        ..Default::default()
    };
    let d = deploy::request(&ctx, &s, new)?;
    created(&ctx, d)
}

pub async fn rollback(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    let (d, s) = find(&ctx, &id)?;
    if d.status != "ready"
        || d.snapshot_enc.is_none()
        || d.preview_id.is_some()
        || s.kind == "database"
    {
        return Err(conflict(
            "This deployment cannot be rolled back to. Only recent successful releases are kept.",
        ));
    }
    let new = NewDeployment {
        trigger: "rollback",
        created_by: Some(auth.user.name),
        branch: d.branch,
        commit_sha: d.commit_sha,
        commit_message: d.commit_message,
        commit_author: d.commit_author,
        image: d.image,
        snapshot_enc: d.snapshot_enc,
        source_deployment_id: Some(d.id),
        ..Default::default()
    };
    let d = deploy::request(&ctx, &s, new)?;
    created(&ctx, d)
}

// --- logs ---

fn parse(line: &str) -> Value {
    let mut p = line.splitn(3, '\t');
    json!({ "ts": p.next().and_then(|t| t.parse::<i64>().ok()), "stream": p.next(), "text": p.next().unwrap_or_default() })
}

#[derive(Deserialize)]
pub struct Tail {
    tail: Option<usize>,
}

pub async fn logs(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Query(q): Query<Tail>,
) -> ApiResult {
    let d = ctx
        .db
        .deployment(&id)?
        .ok_or_else(|| not_found("Deployment"))?;
    let text = tokio::fs::read_to_string(ctx.cfg.deployment_log(&d.id))
        .await
        .unwrap_or_default();
    let skip = q.tail.map_or(0, |t| text.lines().count().saturating_sub(t));
    Ok(Json(
        json!({ "status": d.status, "error": d.error, "lines": text.lines().skip(skip).map(parse).collect::<Vec<_>>() }),
    ))
}

/// Follows the log file. The event id is the byte offset, so a reconnecting client resumes exactly.
pub async fn stream_logs(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Sse<impl Stream<Item = Result<SseEvent, std::convert::Infallible>>>> {
    let d = ctx
        .db
        .deployment(&id)?
        .ok_or_else(|| not_found("Deployment"))?;
    let offset: u64 = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let (tx, rx) = tokio::sync::mpsc::channel::<SseEvent>(64);
    tokio::spawn(async move {
        let path = ctx.cfg.deployment_log(&d.id);
        let mut offset = offset;
        loop {
            // Read the status first: anything logged before it became final is then guaranteed to be sent.
            let current = ctx.db.deployment(&d.id).ok().flatten();
            let finished = current.as_ref().is_none_or(|d| d.finished());
            if let Ok(mut file) = tokio::fs::File::open(&path).await {
                let _ = file.seek(std::io::SeekFrom::Start(offset)).await;
                let mut reader = tokio::io::BufReader::new(file.take(8 << 20));
                let mut line = String::new();
                while reader.read_line(&mut line).await.is_ok_and(|n| n > 0) && line.ends_with('\n')
                {
                    offset += line.len() as u64;
                    let event = SseEvent::default()
                        .id(offset.to_string())
                        .data(parse(line.trim_end_matches('\n')).to_string());
                    if tx.send(event).await.is_err() {
                        return;
                    }
                    line.clear();
                }
            }
            if finished {
                let status = current.map(|d| d.status).unwrap_or_default();
                let _ = tx.send(SseEvent::default().event("end").data(status)).await;
                return;
            }
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_millis(400)) => {}
                _ = tx.closed() => return,
                _ = ctx.shutdown.cancelled() => return,
            }
        }
    });
    let stream =
        futures_util::stream::unfold(
            rx,
            |mut rx| async move { rx.recv().await.map(|e| (Ok(e), rx)) },
        );
    Ok(Sse::new(stream).keep_alive(KeepAlive::default()))
}

// --- previews ---

pub async fn previews(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let mut out = Vec::new();
    for p in ctx.db.all::<Preview>(
        "SELECT * FROM previews WHERE service_id=?1 ORDER BY number DESC",
        [&id],
    )? {
        let mut v = json!(p);
        v["latest_deployment"] = rows(
            &ctx,
            "d.preview_id=?1 ORDER BY d.created_at DESC LIMIT 1",
            [&p.id],
        )?
        .pop()
        .into();
        out.push(v);
    }
    Ok(Json(out.into()))
}

fn close_preview(ctx: &Ctx, p: &Preview) -> ApiResult<()> {
    for d in ctx.db.all::<Deployment>(
        "SELECT * FROM deployments WHERE preview_id=?1 AND finished_at IS NULL",
        [&p.id],
    )? {
        deploy::cancel(ctx, &d)?;
    }
    super::projects::queue(ctx, "delete_preview", &p.id, &p.id)
}

pub async fn delete_preview(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let p = ctx.db.preview(&id)?.ok_or_else(|| not_found("Preview"))?;
    close_preview(&ctx, &p)?;
    ok()
}

pub async fn webhook(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult {
    let refused = || ApiError(StatusCode::UNAUTHORIZED, "Signature check failed".into());
    // The same answer for unknown services and bad signatures, so ids cannot be probed.
    let s = super::services::find(&ctx, &id).map_err(|_| refused())?;
    let secret = ctx.vault.unseal(&s.webhook_secret_enc)?;
    let hook = git::parse_hook(&delivery(&headers), &secret, &body).ok_or_else(refused)?;
    Ok(Json(apply_hook(&ctx, &s, hook)?))
}

fn delivery(headers: &HeaderMap) -> git::HookHeaders<'_> {
    let h = |k: &str| headers.get(k).and_then(|v| v.to_str().ok());
    git::HookHeaders {
        github_event: h("x-github-event"),
        github_signature: h("x-hub-signature-256"),
        gitlab_event: h("x-gitlab-event"),
        gitlab_token: h("x-gitlab-token"),
    }
}

/// Events of a GitHub App: one address for every repository it can see.
pub async fn app_webhook(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> ApiResult {
    let refused = || ApiError(StatusCode::UNAUTHORIZED, "Signature check failed".into());
    let app = github_app::find(&ctx, &id).map_err(|_| refused())?;
    let delivery = delivery(&headers);
    if delivery.github_event.is_none() {
        return Err(refused());
    }
    let secret = ctx.vault.unseal(&app.webhook_secret_enc)?;
    let hook = git::parse_hook(&delivery, &secret, &body).ok_or_else(refused)?;
    if delivery
        .github_event
        .is_some_and(|e| e.starts_with("installation"))
    {
        github_app::sync(&ctx, &app).await?;
        return ok();
    }
    let v: Value = serde_json::from_slice(&body).unwrap_or_default();
    let (Some(installation), Some(repo)) = (
        v["installation"]["id"].as_i64(),
        v["repository"]["full_name"].as_str(),
    ) else {
        return Ok(Json(json!({ "ignored": "event not used" })));
    };
    let services: Vec<Service> = ctx.db.all(
        "SELECT s.* FROM services s JOIN git_connections c ON c.id=json_extract(s.config,'$.source.connection_id')
         WHERE c.app_id=?1 AND c.installation_id=?2 AND lower(json_extract(s.config,'$.source.repo'))=lower(?3) AND s.desired_state<>'deleting'",
        rusqlite::params![app.id, installation, repo],
    )?;
    let mut results = Vec::new();
    for s in &services {
        // One service that cannot deploy must not keep the others from it.
        let result = apply_hook(&ctx, s, hook.clone()).unwrap_or_else(|e| json!({ "error": e.1 }));
        results.push(json!({ "service": s.id, "result": result }));
    }
    Ok(Json(json!({ "services": results })))
}

fn apply_hook(ctx: &Ctx, s: &Service, hook: git::Hook) -> ApiResult<Value> {
    let ignored = |why: &str| Ok(json!({ "ignored": why }));
    let Source::Git {
        branch: production, ..
    } = &s.config.source
    else {
        return ignored("not a Git service");
    };
    match hook {
        git::Hook::Ignored(why) => ignored(why),
        git::Hook::Push(c) => {
            if !s.config.auto_deploy {
                return ignored("automatic deployments are off");
            }
            // Services created without a branch follow whatever they deployed first.
            let followed = if production.is_empty() {
                ctx.db.scalar::<String>("SELECT branch FROM deployments WHERE service_id=?1 AND preview_id IS NULL AND branch IS NOT NULL ORDER BY created_at LIMIT 1", [&s.id])?
            } else {
                Some(production.clone())
            };
            if followed.as_deref() != Some(&c.branch) {
                return ignored("not the production branch");
            }
            if ["[skip ci]", "[ci skip]", "[skip deploy]"]
                .iter()
                .any(|m| c.message.contains(m))
            {
                return ignored("commit asks to skip");
            }
            let d = deploy::request(ctx, s, from_commit("push", None, c))?;
            Ok(json!({ "deployment": d.id }))
        }
        git::Hook::PullRequest {
            number,
            open,
            title,
            fork,
            commit,
        } => {
            let existing: Option<Preview> = ctx.db.one(
                "SELECT * FROM previews WHERE service_id=?1 AND number=?2",
                rusqlite::params![s.id, number],
            )?;
            if !open {
                if let Some(p) = existing {
                    close_preview(ctx, &p)?;
                }
                return Ok(json!({ "closed": number }));
            }
            if !s.config.previews || s.kind != "app" {
                return ignored("previews are off");
            }
            if fork {
                // Anyone can open one, and it would run with this service's preview variables.
                return ignored("pull requests from forks are not deployed");
            }
            let preview = match existing {
                Some(p) => {
                    ctx.db.exec(
                        "UPDATE previews SET title=?2, branch=?3 WHERE id=?1",
                        [&p.id, &title, &commit.branch],
                    )?;
                    p.id
                }
                None => {
                    let server = ctx.server_of(s)?;
                    let pid = util::id("prv");
                    // The random part keeps preview addresses from being guessed and from colliding.
                    let (host, tls) = ctx.generated_host(
                        &server,
                        &format!("{}-pr-{number}-{}", s.slug, util::random(4)),
                    );
                    let url = format!("{}://{host}", if tls == "off" { "http" } else { "https" });
                    ctx.db.exec(
                        "INSERT INTO previews (id, service_id, number, title, branch, url, host, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                        rusqlite::params![pid, s.id, number, title, commit.branch, url, host, util::now()],
                    )?;
                    pid
                }
            };
            let d = deploy::request(ctx, s, from_commit("pull_request", Some(preview), commit))?;
            Ok(json!({ "deployment": d.id }))
        }
    }
}

fn from_commit(trigger: &'static str, preview_id: Option<String>, c: git::Commit) -> NewDeployment {
    NewDeployment {
        trigger,
        preview_id,
        created_by: Some(c.author.clone()).filter(|a| !a.is_empty()),
        branch: Some(c.branch),
        commit_sha: Some(c.sha),
        commit_message: Some(c.message),
        commit_author: Some(c.author),
        ..Default::default()
    }
}
