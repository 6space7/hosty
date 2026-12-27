//! Scheduled commands: runs a command inside the running container of a service.
//!
//! Runs are not jobs of the queue. They can take hours and must not keep deployments waiting, and
//! repeating one after a restart could do harm, so an interrupted run is only marked as failed.
use crate::{app::Ctx, deploy, models::*, util};
use anyhow::{anyhow, Context, Result};
use std::{pin::Pin, sync::Arc, task::Poll, time::Duration};
use tokio::{io::AsyncWrite, sync::Notify};

const OUTPUT_LIMIT: usize = 64 * 1024;
const RUNS_KEPT: i64 = 50;

/// Prints its process id, then becomes a shell running the command with both outputs combined.
/// The process leads its own group, which is how a run that takes too long is stopped completely.
const WRAPPER: &str = "echo $$; exec 2>&1; eval \"$1\"";

/// Keeps the end of the output, where the errors are.
#[derive(Default)]
struct Tail {
    pid: Option<String>,
    started: Arc<Notify>,
    data: Vec<u8>,
    cut: bool,
}

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
        if self.pid.is_none() {
            if let Some(i) = self.data.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = self.data.drain(..=i).collect();
                self.pid = Some(String::from_utf8_lossy(&line).trim().to_string());
                self.started.notify_one();
            }
        }
        if self.data.len() > 2 * OUTPUT_LIMIT {
            self.trim();
        }
    }
    fn trim(&mut self) {
        if self.data.len() > OUTPUT_LIMIT {
            self.data.drain(..self.data.len() - OUTPUT_LIMIT);
            self.cut = true;
        }
    }
    fn text(&mut self) -> String {
        self.trim();
        let text = String::from_utf8_lossy(&self.data).replace('\0', "");
        if self.cut {
            format!("… earlier output was dropped\n{text}")
        } else {
            text
        }
    }
}

impl AsyncWrite for Tail {
    fn poll_write(
        mut self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        self.push(buf);
        Poll::Ready(Ok(buf.len()))
    }
    fn poll_flush(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
    fn poll_shutdown(
        self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> Poll<std::io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// Starts what is due. Called by the monitor.
pub fn run_due(ctx: &Ctx) -> Result<()> {
    let now = util::now();
    let due: Vec<Task> = ctx.db.all("SELECT * FROM tasks WHERE enabled=1", [])?;
    for task in due {
        let Ok(cron) = util::Cron::parse(&task.cron) else {
            continue;
        };
        ctx.db.exec(
            "UPDATE tasks SET checked_at=?2 WHERE id=?1",
            rusqlite::params![task.id, now],
        )?;
        // Missed runs are not made up for after more than an hour of downtime.
        if !cron.due_between(task.checked_at.max(now - 3_600_000), now) {
            continue;
        }
        let ready = ctx
            .db
            .service(&task.service_id)?
            .is_some_and(|s| s.desired_state == "running" && s.active_deployment_id.is_some());
        if !ready {
            continue;
        }
        if let Err(e) = start(ctx, &task, "schedule") {
            tracing::info!("task {}: {e:#}", task.name);
        }
    }
    Ok(())
}

/// Starts a run unless the previous one is still going, and returns its id.
pub fn start(ctx: &Ctx, task: &Task, trigger: &str) -> Result<String> {
    let id = util::id("run");
    let started = ctx.db.exec(
        "INSERT INTO task_runs (id, task_id, status, trigger, created_at)
         SELECT ?1,?2,'running',?3,?4 WHERE NOT EXISTS (SELECT 1 FROM task_runs WHERE task_id=?2 AND status='running')",
        rusqlite::params![id, task.id, trigger, util::now()],
    )?;
    if started == 0 {
        return Err(anyhow!("The previous run has not finished yet"));
    }
    let (ctx, task, run) = (ctx.clone(), task.clone(), id.clone());
    tokio::spawn(async move {
        let mut tail = Tail::default();
        let result = tokio::select! {
            r = perform(&ctx, &task, &mut tail) => r,
            _ = ctx.shutdown.cancelled() => return, // marked as failed on the next start
        };
        if let Err(e) = finish(&ctx, &task, &run, result, tail.text()) {
            tracing::error!("recording a run of {}: {e:#}", task.name);
        }
    });
    Ok(id)
}

async fn perform(ctx: &Ctx, task: &Task, tail: &mut Tail) -> Result<i64> {
    let service = ctx
        .db
        .service(&task.service_id)?
        .ok_or_else(|| anyhow!("the service no longer exists"))?;
    ctx.emit("task", Some(&service.project_id), Some(&service.id), None);
    let wanted = task.container.as_deref().unwrap_or_default();
    let list = deploy::containers(ctx, &service, true).await?;
    let container = list
        .iter()
        .filter(|c| c["State"] == "running")
        .find(|c| wanted.is_empty() || c["Labels"]["com.docker.compose.service"] == wanted)
        .and_then(|c| c["Id"].as_str())
        .context("The service is not running")?;
    let docker = ctx.docker_of(&service)?;
    let command = ["sh", "-c", WRAPPER, "sh", &task.command];
    let limit = Duration::from_secs(task.timeout.max(1) as u64);
    // Counted from when the command runs. Before that there is no process to stop, and on a busy
    // server it would start after we gave up on it.
    let started = tail.started.clone();
    let expired = async {
        let _ = tokio::time::timeout(Duration::from_secs(60), started.notified()).await;
        tokio::time::sleep(limit).await;
    };
    let run = docker.exec(container, &command, &[], None::<&[u8]>, &mut *tail);
    let result = tokio::select! {
        r = run => Some(r),
        _ = expired => None,
    };
    match result {
        Some(result) => {
            let result = result?;
            if tail.pid.is_none() && !result.stderr.is_empty() {
                return Err(anyhow!("{}", result.stderr));
            }
            Ok(result.code)
        }
        None => {
            if let Some(pid) = tail.pid.as_ref().filter(|p| p.parse::<u32>().is_ok()) {
                let stop =
                    format!("kill -TERM -{pid}; sleep 5; kill -KILL -{pid} 2>/dev/null; true");
                docker
                    .exec_ok(container, &["sh", "-c", &stop], None)
                    .await?;
            }
            Err(anyhow!("Stopped after {} seconds", task.timeout))
        }
    }
}

fn finish(ctx: &Ctx, task: &Task, run: &str, result: Result<i64>, output: String) -> Result<()> {
    let (code, error) = match result {
        Ok(0) => (Some(0), None),
        Ok(code) => (Some(code), Some(format!("Exited with code {code}"))),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    ctx.db.exec(
        "UPDATE task_runs SET status=?2, exit_code=?3, error=?4, output=?5, finished_at=?6 WHERE id=?1",
        rusqlite::params![
            run,
            if error.is_none() { "ready" } else { "failed" },
            code,
            error,
            output,
            util::now()
        ],
    )?;
    ctx.db.exec(
        "DELETE FROM task_runs WHERE task_id=?1 AND status<>'running' AND id NOT IN (SELECT id FROM task_runs WHERE task_id=?1 ORDER BY created_at DESC LIMIT ?2)",
        rusqlite::params![task.id, RUNS_KEPT],
    )?;
    let Some(service) = ctx.db.service(&task.service_id)? else {
        return Ok(());
    };
    if error.is_some() {
        ctx.activity(
            "Hosty",
            "task.failed",
            &format!(
                "Scheduled command “{}” of {} failed",
                task.name, service.name
            ),
            Some(&service.project_id),
            Some(&service.id),
        );
    }
    ctx.emit("task", Some(&service.project_id), Some(&service.id), None);
    Ok(())
}

/// Runs that were going when Hosty stopped. Their commands may still have finished by themselves.
pub fn recover(ctx: &Ctx) -> Result<()> {
    ctx.db.exec(
        "UPDATE task_runs SET status='failed', error='Hosty was restarted during this run', finished_at=?1 WHERE status='running'",
        [util::now()],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_keeps_its_end() {
        let mut t = Tail::default();
        t.push(b"4");
        t.push(b"2\nhello ");
        t.push(b"world");
        assert_eq!(t.pid.as_deref(), Some("42"));
        assert_eq!(t.text(), "hello world");
        for _ in 0..100 {
            t.push(&[b'x'; 4096]);
        }
        t.push(b"the end");
        let text = t.text();
        assert!(
            text.starts_with("… earlier")
                && text.ends_with("the end")
                && text.len() < OUTPUT_LIMIT + 100
        );
    }
}
