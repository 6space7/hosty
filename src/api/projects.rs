//! Projects, the dashboard overview and live change notifications.
use super::*;
use crate::{jobs, models::*, servers, util};
use axum::extract::{Path, Query};
use axum::response::sse::{Event as SseEvent, KeepAlive, Sse};
use axum::Extension;
use futures_util::Stream;
use serde::Deserialize;

pub fn find(ctx: &Ctx, id: &str) -> ApiResult<Project> {
    ctx.db
        .one("SELECT * FROM projects WHERE id=?1 OR slug=?1", [id])?
        .ok_or_else(|| not_found("Project"))
}

fn view(ctx: &Ctx, p: &Project, auth: &Auth) -> ApiResult<Value> {
    let services: Vec<Service> =
        ctx.db.all("SELECT * FROM services WHERE project_id=?1 AND desired_state<>'deleting' ORDER BY created_at", [&p.id])?;
    let mut v = json!(p);
    v["services"] = services
        .iter()
        .map(|s| super::services::view_for(ctx, s, auth))
        .collect::<ApiResult<Vec<_>>>()?
        .into();
    v["deleting"] = ctx
        .db
        .setting(&format!("deleting:{}", p.id))
        .is_some()
        .into();
    Ok(v)
}

pub async fn list(State(ctx): State<Ctx>, Extension(auth): Extension<Auth>) -> ApiResult {
    let hidden = teams::hidden(&ctx, &auth)?;
    let projects: Vec<Project> = ctx
        .db
        .all("SELECT * FROM projects ORDER BY created_at DESC", [])?;
    Ok(Json(
        projects
            .iter()
            .filter(|p| !hidden.contains(&p.id))
            .map(|p| view(&ctx, p, &auth))
            .collect::<ApiResult<Vec<_>>>()?
            .into(),
    ))
}

pub async fn get_one(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    Ok(Json(view(&ctx, &find(&ctx, &id)?, &auth)?))
}

#[derive(Deserialize)]
pub struct Body {
    name: Option<String>,
    description: Option<String>,
    /// Empty for everyone
    team_id: Option<String>,
}

pub async fn create(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<Body>,
) -> ApiResult {
    let name = b
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .ok_or_else(|| bad("Give the project a name"))?
        .to_string();
    let team = teams::choose(&ctx, &auth, &b.team_id.unwrap_or_default())?;
    let base = util::slugify(&name);
    let mut slug = base.clone();
    while ctx
        .db
        .scalar::<i64>("SELECT 1 FROM projects WHERE slug=?1", [&slug])?
        .is_some()
    {
        slug = format!("{base}-{}", util::random(4));
    }
    let id = util::id("prj");
    ctx.db.exec(
        "INSERT INTO projects (id, name, slug, description, created_at, team_id) VALUES (?1,?2,?3,?4,?5,?6)",
        rusqlite::params![
            id,
            name,
            slug,
            b.description.unwrap_or_default().trim(),
            util::now(),
            team
        ],
    )?;
    ctx.activity(
        &auth.user.name,
        "project.created",
        &format!("Project {name} was created"),
        Some(&id),
        None,
    );
    ctx.emit("project", Some(&id), None, None);
    get_one(State(ctx), Extension(auth), Path(id)).await
}

pub async fn update(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
    Json(b): Json<Body>,
) -> ApiResult {
    let p = find(&ctx, &id)?;
    if let Some(team) = &b.team_id {
        if auth.level() != Access::Admin {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "Only administrators can move a project to another team".into(),
            ));
        }
        ctx.db.exec(
            "UPDATE projects SET team_id=?2 WHERE id=?1",
            rusqlite::params![p.id, teams::choose(&ctx, &auth, team)?],
        )?;
    }
    let name = b
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or(p.name);
    ctx.db.exec(
        "UPDATE projects SET name=?2, description=?3 WHERE id=?1",
        [&p.id, &name, b.description.unwrap_or(p.description).trim()],
    )?;
    ctx.emit("project", Some(&p.id), None, None);
    get_one(State(ctx), Extension(auth), Path(p.id)).await
}

pub async fn remove(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    let p = find(&ctx, &id)?;
    let services: Vec<Service> = ctx
        .db
        .all("SELECT * FROM services WHERE project_id=?1", [&p.id])?;
    ctx.activity(
        &auth.user.name,
        "project.deleted",
        &format!("Project {} was deleted", p.name),
        None,
        None,
    );
    if services.is_empty() {
        ctx.db.exec("DELETE FROM projects WHERE id=?1", [&p.id])?;
    } else {
        ctx.db.set_setting(&format!("deleting:{}", p.id), &p.id)?;
        for s in &services {
            super::services::queue_delete(&ctx, s)?;
        }
    }
    ctx.emit("project", Some(&p.id), None, None);
    ok()
}

#[derive(Deserialize)]
pub struct Page {
    project: Option<String>,
    before: Option<i64>,
    limit: Option<i64>,
}

const ACTIVITY: &str = "SELECT a.*, p.name AS project_name, p.slug AS project_slug FROM activity a LEFT JOIN projects p ON p.id=a.project_id";
const VISIBLE: &str =
    "(a.project_id IS NULL OR a.project_id NOT IN (SELECT value FROM json_each(?4)))";

pub async fn activity(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Query(q): Query<Page>,
) -> ApiResult {
    let hidden = json!(teams::hidden(&ctx, &auth)?).to_string();
    let project = q.project.map(|p| find(&ctx, &p)).transpose()?.map(|p| p.id);
    let rows: Vec<Value> = ctx.db.all(
        &format!("{ACTIVITY} WHERE (?1 IS NULL OR a.project_id=?1) AND a.id<?2 AND {VISIBLE} ORDER BY a.id DESC LIMIT ?3"),
        rusqlite::params![project, q.before.unwrap_or(i64::MAX), q.limit.unwrap_or(50).clamp(1, 200), hidden],
    )?;
    Ok(Json(rows.into()))
}

pub async fn overview(State(ctx): State<Ctx>, Extension(auth): Extension<Auth>) -> ApiResult {
    let Json(projects) = list(State(ctx.clone()), Extension(auth.clone())).await?;
    let hidden = json!(teams::hidden(&ctx, &auth)?).to_string();
    let deployments = super::deployments::rows(
        &ctx,
        "p.id NOT IN (SELECT value FROM json_each(?1)) ORDER BY d.created_at DESC LIMIT 8",
        [&hidden],
    )?;
    let recent = Page {
        project: None,
        before: None,
        limit: Some(8),
    };
    let Json(activity) = activity(State(ctx.clone()), Extension(auth), Query(recent)).await?;
    let mut list = Vec::new();
    for s in ctx
        .db
        .all::<Server>("SELECT * FROM servers ORDER BY is_local DESC, name", [])?
    {
        list.push(servers::details(&ctx, &s).await);
    }
    Ok(Json(
        json!({ "projects": projects, "deployments": deployments, "activity": activity, "servers": list }),
    ))
}

pub async fn events(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
) -> Sse<impl Stream<Item = Result<SseEvent, std::convert::Infallible>>> {
    let rx = ctx.events.subscribe();
    let shutdown = ctx.shutdown.clone();
    let stream = futures_util::stream::unfold(rx, move |mut rx| {
        let (ctx, auth, shutdown) = (ctx.clone(), auth.clone(), shutdown.clone());
        async move {
            let event = loop {
                let event = tokio::select! {
                    e = rx.recv() => e,
                    _ = shutdown.cancelled() => return None,
                };
                let project = event.as_ref().ok().and_then(|e| e.project_id.as_ref());
                let hidden = project
                    .is_some_and(|p| teams::hidden(&ctx, &auth).map_or(true, |h| h.contains(p)));
                if !hidden {
                    break event;
                }
            };
            use tokio::sync::broadcast::error::RecvError;
            let event = match event {
                Ok(e) => SseEvent::default().data(serde_json::to_string(&e).unwrap_or_default()),
                Err(RecvError::Lagged(_)) => SseEvent::default().data(r#"{"kind":"resync"}"#),
                Err(RecvError::Closed) => return None,
            };
            Some((Ok(event), rx))
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

pub fn queue(ctx: &Ctx, kind: &str, payload: &str, lock: &str) -> ApiResult<()> {
    Ok(jobs::enqueue(ctx, kind, payload, lock, 3)?)
}
