//! Looks after room: clears old build cache before a disk fills, and says when a disk is nearly
//! full or a service stays close to its memory limit.
use crate::{app::Ctx, deploy, models::*, notify, util};
use std::collections::HashMap;

/// Percent of the disk above which people are told, and below which it counts as solved.
const DISK: (f64, f64) = (90.0, 85.0);
const MEMORY: (f64, f64) = (90.0, 80.0);
/// How many checks in a row something has to be high; five minutes at the usual interval.
const PATIENCE: u32 = 10;
const CLEAN_EVERY: i64 = 6 * 3_600_000;

/// Raised by a value that stays high, and cleared well below that, so that a value moving around
/// the limit is one message and not many.
#[derive(Default)]
struct Alarm {
    checks: u32,
    raised: bool,
}

impl Alarm {
    /// `Some(true)` when it goes off and `Some(false)` when it is over.
    fn check(&mut self, value: f64, (high, low): (f64, f64)) -> Option<bool> {
        self.checks = if value >= high { self.checks + 1 } else { 0 };
        if !self.raised && self.checks >= PATIENCE {
            self.raised = true;
            return Some(true);
        }
        if self.raised && value < low {
            self.raised = false;
            return Some(false);
        }
        None
    }
}

#[derive(Default)]
pub struct Usage {
    disks: HashMap<String, Alarm>,
    memory: HashMap<String, Alarm>,
    cleaned: HashMap<String, i64>,
}

impl Usage {
    pub fn disk(&mut self, ctx: &Ctx, server: &Server, used: u64, total: u64) {
        if total == 0 {
            return;
        }
        let percent = 100.0 * used as f64 / total as f64;
        let limit = ctx.cfg.clean_disk_at as f64;
        let now = util::now();
        let last = self.cleaned.get(&server.id).copied().unwrap_or(0);
        if limit > 0.0 && percent >= limit && now - last >= CLEAN_EVERY {
            self.cleaned.insert(server.id.clone(), now);
            // Clearing gigabytes takes a while, and the monitor has other things to look at.
            tokio::spawn(clean(ctx.clone(), server.clone()));
        }
        let Some(high) = self
            .disks
            .entry(server.id.clone())
            .or_default()
            .check(percent, DISK)
        else {
            return;
        };
        let (action, title, detail) = if high {
            (
                "server.disk_full",
                format!("The disk of {} is {percent:.0}% full", server.name),
                format!(
                    "{} are free. Deployments, backups and databases fail when nothing is left. Delete services, volumes or local backups you no longer need, or enlarge the disk.",
                    size(total.saturating_sub(used))
                ),
            )
        } else {
            (
                "server.disk_ok",
                format!("The disk of {} has room again", server.name),
                format!("{} are free.", size(total.saturating_sub(used))),
            )
        };
        ctx.activity("Hosty", action, &title, None, None);
        notify::send(
            ctx,
            notify::Note {
                event: "usage".into(),
                title,
                detail,
                url: format!("{}/servers", ctx.dashboard_url()),
                subject: server.id.clone(),
                at: now,
                good: !high,
            },
        );
    }

    /// `percent` is that of the replica closest to the limit.
    pub fn memory(&mut self, ctx: &Ctx, service: &Service, percent: f64) {
        let alarm = self.memory.entry(service.id.clone()).or_default();
        let (action, message) = match alarm.check(percent, MEMORY) {
            Some(true) => (
                "service.memory_high",
                format!("{} is close to its memory limit", service.name),
            ),
            Some(false) => (
                "service.memory_ok",
                format!("{} is well below its memory limit again", service.name),
            ),
            None => return,
        };
        ctx.activity(
            "Hosty",
            action,
            &message,
            Some(&service.project_id),
            Some(&service.id),
        );
    }
}

async fn clean(ctx: Ctx, server: Server) {
    let docker = ctx.docker(&server);
    match docker.prune_build_cache(Some("24h")).await {
        Ok(freed) => {
            deploy::build::release_builder(&ctx, &docker, true).await;
            tracing::info!("cleared {} of build cache on {}", size(freed), server.name);
            if freed >= 100_000_000 {
                let message = format!(
                    "Cleared {} of old build cache on {}, because the disk was filling up",
                    size(freed),
                    server.name
                );
                ctx.activity("Hosty", "server.cleaned", &message, None, None);
            }
        }
        Err(e) => tracing::warn!("clearing the build cache on {}: {e:#}", server.name),
    }
}

fn size(bytes: u64) -> String {
    match bytes as f64 {
        b if b >= 1e9 => format!("{:.1} GB", b / 1e9),
        b => format!("{:.0} MB", b / 1e6),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_message_until_it_is_over() {
        let mut a = Alarm::default();
        let mut run = |values: &[f64]| -> Vec<bool> {
            values.iter().filter_map(|v| a.check(*v, DISK)).collect()
        };
        assert!(run(&[95.0; 9]).is_empty());
        assert!(run(&[89.0]).is_empty(), "a peak starts the count again");
        assert!(run(&[95.0; 9]).is_empty());
        assert_eq!(run(&[95.0]), [true]);
        assert!(run(&[88.0, 95.0, 86.0, 97.0]).is_empty());
        assert!(run(&[95.0; 30]).is_empty());
        assert_eq!(run(&[84.0, 83.0]), [false]);
        assert_eq!(run(&[95.0; 10]), [true]);
    }
}
