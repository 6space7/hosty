//! Persistent job queue on SQLite. Jobs survive restarts, and jobs sharing a lock key run strictly
//! one after another.
use crate::{
    app::{App, Ctx},
    backup, deploy, notify, servers, util,
};
use anyhow::Result;
use serde::Deserialize;
use std::time::Duration;
use tokio::task::JoinSet;

#[derive(Deserialize, Debug, Clone)]
struct Job {
    id: i64,
    kind: String,
    payload: String,
    attempts: i64,
    max_attempts: i64,
}

/// Messages have a worker of their own, so a long build never holds one back.
#[derive(Clone, Copy, PartialEq)]
pub enum Lane {
    Work,
    Notify,
}

pub fn enqueue(
    ctx: &App,
    kind: &str,
    payload: &str,
    lock_key: &str,
    max_attempts: i64,
) -> Result<()> {
    enqueue_at(ctx, kind, payload, lock_key, max_attempts, util::now())
}

pub fn enqueue_at(
    ctx: &App,
    kind: &str,
    payload: &str,
    lock_key: &str,
    max_attempts: i64,
    run_at: i64,
) -> Result<()> {
    ctx.db.exec(
        "INSERT INTO jobs (kind, payload, lock_key, max_attempts, run_at, created_at) VALUES (?1,?2,?3,?4,?5,?6)",
        rusqlite::params![kind, payload, lock_key, max_attempts, run_at, util::now()],
    )?;
    if kind == "notify" {
        ctx.notify_wake.notify_one();
    } else {
        ctx.job_wake.notify_one();
    }
    Ok(())
}

fn claim(ctx: &Ctx, lane: Lane) -> Result<Option<Job>> {
    ctx.db.one(
        "UPDATE jobs SET status='running', attempts=attempts+1, started_at=?1 WHERE id=(
           SELECT id FROM jobs j WHERE status='queued' AND run_at<=?1 AND (kind='notify')=?2
             AND NOT EXISTS (SELECT 1 FROM jobs r WHERE r.status='running' AND r.lock_key=j.lock_key)
           ORDER BY id LIMIT 1)
         RETURNING id, kind, payload, attempts, max_attempts",
        rusqlite::params![util::now(), lane == Lane::Notify],
    )
}

async fn execute(ctx: &Ctx, job: &Job) -> Result<()> {
    match job.kind.as_str() {
        "deploy" => deploy::run(ctx, &job.payload).await,
        "backup" => backup::run(ctx, &job.payload).await,
        "restore" => backup::restore(ctx, &job.payload).await,
        "delete_service" => deploy::delete_service(ctx, &job.payload).await,
        "delete_preview" => deploy::delete_preview(ctx, &job.payload).await,
        "notify" => notify::run(ctx, &job.payload).await,
        "provision_server" => servers::provision(ctx, &job.payload).await,
        other => anyhow::bail!("unknown job kind {other}"),
    }
}

/// Work that was running when the process stopped goes back to the queue. Every job is written to
/// be repeatable, so running it again from the start is safe.
pub fn recover(ctx: &Ctx) -> Result<()> {
    let n = ctx.db.exec(
        "UPDATE jobs SET status='queued', attempts=max(attempts-1,0) WHERE status='running'",
        [],
    )?;
    if n > 0 {
        tracing::info!("resuming {n} interrupted job(s)");
    }
    Ok(())
}

pub async fn worker(ctx: Ctx, lane: Lane) {
    let mut running = JoinSet::new();
    let wake = if lane == Lane::Notify {
        &ctx.notify_wake
    } else {
        &ctx.job_wake
    };
    loop {
        while running.len() < ctx.cfg.concurrency.max(1) && !ctx.shutdown.is_cancelled() {
            let job = match claim(&ctx, lane) {
                Ok(Some(job)) => job,
                Ok(None) => break,
                Err(e) => {
                    tracing::error!("job queue: {e:#}");
                    break;
                }
            };
            let ctx = ctx.clone();
            running.spawn(async move {
                // A panic must fail this job, not strand it in `running`.
                let result = {
                    let (ctx, job) = (ctx.clone(), job.clone());
                    tokio::spawn(async move { execute(&ctx, &job).await }).await.unwrap_or_else(|e| Err(anyhow::anyhow!("job panicked: {e}")))
                };
                if ctx.shutdown.is_cancelled() {
                    return; // left as `running`, picked up by recover()
                }
                let now = util::now();
                let update = match result {
                    Ok(()) => ctx.db.exec("UPDATE jobs SET status='done', finished_at=?2 WHERE id=?1", [job.id, now]),
                    Err(e) => {
                        // Payloads of messages are long and partly private.
                        let what = if lane == Lane::Notify { "" } else { &job.payload };
                        tracing::warn!("{} {what} failed: {e:#}", job.kind);
                        let retry = job.attempts < job.max_attempts;
                        ctx.db.exec(
                            "UPDATE jobs SET status=?2, error=?3, run_at=?4, finished_at=?5 WHERE id=?1",
                            rusqlite::params![
                                job.id,
                                if retry { "queued" } else { "failed" },
                                format!("{e:#}"),
                                now + 15_000 * job.attempts,
                                (!retry).then_some(now)
                            ],
                        )
                    }
                };
                if let Err(e) = update {
                    tracing::error!("job {} could not be recorded: {e:#}", job.id);
                }
            });
        }
        tokio::select! {
            _ = wake.notified() => {}
            Some(_) = running.join_next(), if !running.is_empty() => {}
            _ = tokio::time::sleep(Duration::from_secs(15)) => {}
            _ = ctx.shutdown.cancelled() => return,
        }
    }
}
