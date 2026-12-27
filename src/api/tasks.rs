//! Scheduled commands of a service.
use super::*;
use crate::{models::*, tasks};
use axum::extract::Path;
use serde::Deserialize;

fn find(ctx: &Ctx, id: &str) -> ApiResult<Task> {
    ctx.db
        .one("SELECT * FROM tasks WHERE id=?1", [id])?
        .ok_or_else(|| not_found("Scheduled command"))
}

fn view(ctx: &Ctx, t: &Task) -> ApiResult<Value> {
    let mut v = json!(t);
    v["next_run_at"] = json!(util::Cron::parse(&t.cron)
        .ok()
        .filter(|_| t.enabled == 1)
        .and_then(|c| c.next(util::now())));
    v["last_run"] = json!(ctx.db.one::<Value>(
        "SELECT id, status, error, created_at, finished_at FROM task_runs WHERE task_id=?1 ORDER BY created_at DESC LIMIT 1",
        [&t.id],
    )?);
    Ok(v)
}

pub async fn list(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    super::services::find(&ctx, &id)?;
    let all: Vec<Task> = ctx.db.all(
        "SELECT * FROM tasks WHERE service_id=?1 ORDER BY created_at",
        [&id],
    )?;
    Ok(Json(
        all.iter()
            .map(|t| view(&ctx, t))
            .collect::<ApiResult<Vec<_>>>()?
            .into(),
    ))
}

#[derive(Deserialize)]
pub struct TaskBody {
    name: Option<String>,
    cron: Option<String>,
    command: Option<String>,
    container: Option<String>,
    timeout: Option<i64>,
    enabled: Option<bool>,
}

impl TaskBody {
    fn check(&self) -> ApiResult<()> {
        if let Some(cron) = &self.cron {
            util::Cron::parse(cron).map_err(bad)?;
        }
        if self.command.as_ref().is_some_and(|c| c.trim().is_empty()) {
            return Err(bad("Enter a command"));
        }
        if self.timeout.is_some_and(|t| !(1..=86_400).contains(&t)) {
            return Err(bad("The time limit must be between 1 second and 24 hours"));
        }
        Ok(())
    }
}

pub async fn create(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Json(b): Json<TaskBody>,
) -> ApiResult {
    super::services::find(&ctx, &id)?;
    b.check()?;
    let command = b.command.ok_or_else(|| bad("Enter a command"))?;
    let cron = b.cron.ok_or_else(|| bad("Enter a schedule"))?;
    let name = b
        .name
        .map(|n| n.trim().to_string())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| command.chars().take(40).collect());
    let task = util::id("tsk");
    ctx.db.exec(
        "INSERT INTO tasks (id, service_id, name, cron, command, container, timeout, enabled, checked_at, created_at) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?9)",
        rusqlite::params![
            task,
            id,
            name,
            cron.trim(),
            command.trim(),
            b.container.filter(|c| !c.is_empty()),
            b.timeout.unwrap_or(3600),
            b.enabled.unwrap_or(true),
            util::now()
        ],
    )?;
    Ok(Json(view(&ctx, &find(&ctx, &task)?)?))
}

pub async fn update(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Json(b): Json<TaskBody>,
) -> ApiResult {
    find(&ctx, &id)?;
    b.check()?;
    // Evaluated from now on, so a changed schedule does not fire for the past.
    ctx.db.exec(
        "UPDATE tasks SET name=coalesce(?2,name), cron=coalesce(?3,cron), command=coalesce(?4,command),
           container=CASE WHEN ?5 IS NULL THEN container ELSE nullif(?5,'') END, timeout=coalesce(?6,timeout), enabled=coalesce(?7,enabled), checked_at=?8 WHERE id=?1",
        rusqlite::params![id, b.name.filter(|n| !n.trim().is_empty()), b.cron, b.command, b.container, b.timeout, b.enabled, util::now()],
    )?;
    Ok(Json(view(&ctx, &find(&ctx, &id)?)?))
}

pub async fn remove(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    find(&ctx, &id)?;
    ctx.db.exec("DELETE FROM tasks WHERE id=?1", [&id])?;
    ok()
}

pub async fn run(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let run = tasks::start(&ctx, &find(&ctx, &id)?, "manual").map_err(conflict)?;
    Ok(Json(json!({ "id": run })))
}

pub async fn runs(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    find(&ctx, &id)?;
    Ok(Json(json!(ctx.db.all::<Value>(
        "SELECT * FROM task_runs WHERE task_id=?1 ORDER BY created_at DESC LIMIT 50",
        [&id]
    )?)))
}
