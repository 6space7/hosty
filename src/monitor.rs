//! One background loop that observes and repairs: metrics, crashed or missing containers, server
//! reachability, backup schedules and housekeeping.
use crate::{
    app::{Ctx, Health},
    backup, deploy,
    models::*,
    proxy, servers, tasks, util,
};
use anyhow::Result;
use serde_json::Value;
use std::{collections::HashMap, time::Duration};

#[derive(Default)]
struct State {
    /// container id → (time, cpu ns, rx, tx)
    containers: HashMap<String, (i64, u64, u64, u64)>,
    hosts: HashMap<String, (i64, servers::HostSample)>,
    /// service id → (failed repairs, earliest next attempt)
    repairs: HashMap<String, (u32, i64)>,
    /// services whose crash was reported → since when they are healthy again
    down: HashMap<String, Option<i64>>,
    usage: crate::usage::Usage,
    last_schedule: i64,
    last_hourly: i64,
    /// Servers whose proxy this process has written. A newer Hosty may lay routes out differently.
    proxies: std::collections::HashSet<String>,
}

pub async fn run(ctx: Ctx) {
    let mut state = State::default();
    let mut tick = tokio::time::interval(Duration::from_secs(ctx.cfg.monitor_interval.max(2)));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            _ = ctx.shutdown.cancelled() => return,
        }
        let list: Vec<Server> = match ctx
            .db
            .all("SELECT * FROM servers WHERE status<>'provisioning'", [])
        {
            Ok(l) => l,
            Err(e) => {
                tracing::error!("monitor: {e:#}");
                continue;
            }
        };
        for server in list {
            if let Err(e) = check_server(&ctx, &server, &mut state).await {
                tracing::debug!("server {}: {e:#}", server.name);
            }
        }
        let now = util::now();
        if now - state.last_schedule >= 30_000 {
            state.last_schedule = now;
            if let Err(e) = backup::run_schedules(&ctx) {
                tracing::error!("backup schedules: {e:#}");
            }
            if let Err(e) = tasks::run_due(&ctx) {
                tracing::error!("scheduled commands: {e:#}");
            }
        }
        if now - state.last_hourly >= 3_600_000 {
            state.last_hourly = now;
            if let Err(e) = housekeeping(&ctx) {
                tracing::error!("housekeeping: {e:#}");
            }
            crate::update::tick(&ctx).await;
        }
    }
}

async fn check_server(ctx: &Ctx, server: &Server, state: &mut State) -> Result<()> {
    let docker = ctx.docker(server);
    if let Err(e) = docker.ping().await {
        let message = if server.is_local {
            format!("{e:#}")
        } else {
            "Not reachable over SSH".into()
        };
        return servers::set_status(ctx, &server.id, "offline", Some(&message));
    }
    if server.status != "online" {
        if let Err(e) = servers::bring_online(ctx, server).await {
            return servers::set_status(ctx, &server.id, "offline", Some(&format!("{e:#}")));
        }
    }
    sample_host(ctx, server, state).await?;

    let containers = docker.list(&[ctx.label()]).await?;
    let proxy_name = format!("/{}", proxy::container(ctx));
    if !containers
        .iter()
        .any(|c| c["Names"][0] == proxy_name.as_str() && c["State"] == "running")
    {
        tracing::warn!("reverse proxy on {} is down, restoring it", server.name);
        proxy::ensure(ctx, server).await?;
        proxy::sync(ctx, &server.id).await?;
        state.proxies.insert(server.id.clone());
    } else if !state.proxies.contains(&server.id) {
        proxy::sync(ctx, &server.id).await?;
        state.proxies.insert(server.id.clone());
    }

    let mut by_service: HashMap<&str, Vec<&Value>> = HashMap::new();
    for c in &containers {
        let l = &c["Labels"];
        if let Some(id) = l["hosty.service"]
            .as_str()
            .filter(|_| l["hosty.preview"] == "" && l["hosty.role"] != "release")
        {
            by_service.entry(id).or_default().push(c);
        }
    }
    for service in ctx.db.all::<Service>(
        "SELECT * FROM services WHERE server_id=?1 AND active_deployment_id IS NOT NULL",
        [&server.id],
    )? {
        let own = by_service.remove(service.id.as_str()).unwrap_or_default();
        sample_service(ctx, &docker, &service, &own, state).await;
        if let Err(e) = reconcile(ctx, &docker, &service, &own, state).await {
            tracing::warn!("reconciling {}: {e:#}", service.name);
        }
    }
    let now = util::now();
    state
        .containers
        .retain(|_, (seen, ..)| now - *seen < 600_000);
    Ok(())
}

async fn sample_host(ctx: &Ctx, server: &Server, state: &mut State) -> Result<()> {
    let s = servers::host_sample(ctx, server).await?;
    let now = util::now();
    state.usage.disk(ctx, server, s.disk_used, s.disk_total);
    if let Some((then, p)) = state.hosts.get(&server.id) {
        let secs = (now - then).max(1) as f64 / 1000.0;
        let total = s.cpu_total.saturating_sub(p.cpu_total).max(1) as f64;
        let cpu = 100.0 * (1.0 - s.cpu_idle.saturating_sub(p.cpu_idle) as f64 / total);
        record(
            ctx,
            &server.id,
            now,
            cpu.clamp(0.0, 100.0),
            (s.mem_used, s.mem_total),
            (
                s.rx.saturating_sub(p.rx) as f64 / secs,
                s.tx.saturating_sub(p.tx) as f64 / secs,
            ),
            (s.disk_used, s.disk_total),
        )?;
        ctx.db.exec(
            "UPDATE metrics SET cpu_sys=?3, load1=?4, load5=?5, load15=?6, io=?7 WHERE subject=?1 AND ts=?2",
            rusqlite::params![
                server.id,
                now,
                (100.0 * s.cpu_sys.saturating_sub(p.cpu_sys) as f64 / total).min(100.0),
                s.load[0],
                s.load[1],
                s.load[2],
                s.io.saturating_sub(p.io) as f64 / secs
            ],
        )?;
    }
    if server.info["boot"].as_u64() != Some(s.boot) {
        ctx.db.exec(
            "UPDATE servers SET info=json_set(info, '$.boot', ?2, '$.cpu', ?3) WHERE id=?1",
            rusqlite::params![server.id, s.boot as i64, s.cpu_model],
        )?;
    }
    state.hosts.insert(server.id.clone(), (now, s));
    Ok(())
}

fn record(
    ctx: &Ctx,
    subject: &str,
    ts: i64,
    cpu: f64,
    mem: (u64, u64),
    net: (f64, f64),
    disk: (u64, u64),
) -> Result<()> {
    ctx.db.exec(
        "INSERT OR REPLACE INTO metrics (subject, ts, cpu, mem, mem_limit, rx, tx, disk, disk_total) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)",
        rusqlite::params![
            subject,
            ts,
            cpu,
            mem.0 as i64,
            mem.1 as i64,
            net.0,
            net.1,
            disk.0 as i64,
            disk.1 as i64
        ],
    )?;
    Ok(())
}

async fn sample_service(
    ctx: &Ctx,
    docker: &crate::docker::Docker,
    service: &Service,
    containers: &[&Value],
    state: &mut State,
) {
    let (mut cpu, mut mem, mut limit, mut rx, mut tx, mut sampled) = (0.0, 0, 0, 0.0, 0.0, false);
    let mut fullest: Option<f64> = None;
    for c in containers.iter().filter(|c| c["State"] == "running") {
        let Some(id) = c["Id"].as_str() else { continue };
        let Ok(s) = docker.stats(id).await else {
            continue;
        };
        let now = util::now();
        let total = s["cpu_stats"]["cpu_usage"]["total_usage"]
            .as_u64()
            .unwrap_or(0);
        let m = &s["memory_stats"];
        // Page cache is reclaimable and would make every service look memory hungry.
        let used = m["usage"]
            .as_u64()
            .unwrap_or(0)
            .saturating_sub(m["stats"]["inactive_file"].as_u64().unwrap_or(0));
        mem += used;
        // Without a limit Docker reports the memory of the whole machine.
        if service.config.memory_mb.is_some() {
            let own = m["limit"].as_u64().unwrap_or(0);
            limit += own;
            if own > 0 {
                let percent = 100.0 * used as f64 / own as f64;
                fullest = Some(fullest.unwrap_or(0.0).max(percent));
            }
        }
        let sum = |k: &str| {
            s["networks"]
                .as_object()
                .into_iter()
                .flatten()
                .filter_map(|(_, n)| n[k].as_u64())
                .sum::<u64>()
        };
        let (r, t) = (sum("rx_bytes"), sum("tx_bytes"));
        if let Some((then, pc, pr, pt)) = state.containers.insert(id.into(), (now, total, r, t)) {
            let secs = (now - then).max(1) as f64 / 1000.0;
            cpu += total.saturating_sub(pc) as f64 / (secs * 1e9) * 100.0;
            rx += r.saturating_sub(pr) as f64 / secs;
            tx += t.saturating_sub(pt) as f64 / secs;
            sampled = true;
        }
    }
    if let Some(percent) = fullest {
        state.usage.memory(ctx, service, percent);
    }
    if sampled {
        if let Err(e) = record(
            ctx,
            &service.id,
            util::now(),
            cpu,
            (mem, limit),
            (rx, tx),
            (0, 0),
        ) {
            tracing::warn!("metrics: {e:#}");
        }
    }
}

async fn reconcile(
    ctx: &Ctx,
    docker: &crate::docker::Docker,
    service: &Service,
    containers: &[&Value],
    state: &mut State,
) -> Result<()> {
    // Deployments, backups and restores stop containers on purpose.
    let busy = ctx
        .db
        .scalar::<i64>(
            "SELECT 1 FROM jobs WHERE lock_key=?1 AND status IN ('queued','running')",
            [&service.id],
        )?
        .is_some();
    let Some(d) = service
        .active_deployment_id
        .as_deref()
        .map(|id| ctx.db.deployment(id))
        .transpose()?
        .flatten()
    else {
        return Ok(());
    };
    let expected: Vec<&str> = d
        .containers
        .iter()
        .map(|c| c.split_once('=').map_or(c.as_str(), |(_, n)| n))
        .collect();
    let find = |name: &str| {
        containers.iter().find(|c| {
            c["Names"][0]
                .as_str()
                .is_some_and(|n| n.trim_start_matches('/') == name)
        })
    };

    let mut running = 0;
    let mut stopped = Vec::new();
    let mut missing = false;
    let mut restarts = 0;
    let mut looping = false;
    for name in &expected {
        match find(name) {
            Some(c) => {
                let id = c["Id"].as_str().unwrap_or_default();
                match c["State"].as_str().unwrap_or_default() {
                    "running" | "paused" => running += 1,
                    "restarting" => looping = true,
                    _ => stopped.push(id.to_string()),
                }
                if let Ok(i) = docker.inspect(id).await {
                    restarts += i["RestartCount"].as_i64().unwrap_or(0);
                }
            }
            None => missing = true,
        }
    }
    let healthy = running == expected.len();
    let label = match service.desired_state.as_str() {
        "running" if healthy => "running",
        "running" if running > 0 => "degraded",
        "running" if busy && !looping => "deploying",
        "running" => "crashed",
        _ => "stopped",
    };
    let health = Health {
        state: label.into(),
        running,
        total: expected.len(),
        restarts,
    };
    let previous = ctx
        .health
        .lock()
        .unwrap()
        .insert(service.id.clone(), health.clone());
    if previous.as_ref() != Some(&health) {
        ctx.emit(
            "service",
            Some(&service.project_id),
            Some(&service.id),
            None,
        );
        if label == "crashed" && !state.down.contains_key(&service.id) {
            state.down.insert(service.id.clone(), None);
            ctx.activity(
                "Hosty",
                "service.crashed",
                &format!("{} stopped unexpectedly", service.name),
                Some(&service.project_id),
                Some(&service.id),
            );
        }
    }
    if healthy {
        state.repairs.remove(&service.id);
        // Something that keeps crashing also runs for a moment each time.
        let steady = 2_000 * ctx.cfg.monitor_interval.max(2) as i64;
        let now = util::now();
        let back = state.down.get_mut(&service.id);
        if back.is_some_and(|since| now - *since.get_or_insert(now) >= steady) {
            state.down.remove(&service.id);
            ctx.activity(
                "Hosty",
                "service.recovered",
                &format!("{} is running again", service.name),
                Some(&service.project_id),
                Some(&service.id),
            );
        }
        return Ok(());
    }
    if service.desired_state != "running" {
        state.down.remove(&service.id); // stopped on purpose
        return Ok(());
    }
    if let Some(since) = state.down.get_mut(&service.id) {
        *since = None;
    }
    if busy {
        return Ok(());
    }
    let (failures, next) = state.repairs.get(&service.id).copied().unwrap_or((0, 0));
    let now = util::now();
    if now < next || !(missing || !stopped.is_empty()) {
        return Ok(()); // Docker's own restart policy handles crash loops
    }
    state.repairs.insert(
        service.id.clone(),
        (failures + 1, now + (30_000i64 << failures.min(7))),
    );
    if missing {
        tracing::warn!(
            "containers of {} disappeared, recreating them",
            service.name
        );
        let new = NewDeployment {
            trigger: "recovery",
            branch: d.branch.clone(),
            commit_sha: d.commit_sha.clone(),
            commit_message: d.commit_message.clone(),
            commit_author: d.commit_author.clone(),
            image: d.image.clone(),
            snapshot_enc: d.snapshot_enc.clone(),
            source_deployment_id: Some(d.id.clone()),
            ..Default::default()
        };
        deploy::request(ctx, service, new)?;
    } else {
        for id in stopped {
            tracing::warn!("starting stopped container of {}", service.name);
            docker.start(&id).await?;
        }
    }
    Ok(())
}

fn housekeeping(ctx: &Ctx) -> Result<()> {
    let now = util::now();
    const HOUR: i64 = 3_600_000;
    // Raw samples for a day, then ten-minute averages for a week.
    ctx.db.tx(|tx| {
        let cutoff = (now - 24 * HOUR) / 600_000 * 600_000;
        tx.execute(
            "INSERT OR REPLACE INTO metrics SELECT subject, ts/600000*600000, avg(cpu), CAST(avg(mem) AS INTEGER), max(mem_limit), avg(rx), avg(tx), max(disk), max(disk_total), avg(cpu_sys), avg(load1), avg(load5), avg(load15), avg(io)
               FROM metrics WHERE ts<?1 GROUP BY subject, ts/600000 HAVING count(*)>1",
            [cutoff],
        )?;
        tx.execute("DELETE FROM metrics WHERE (ts<?1 AND ts%600000<>0) OR ts<?2", [cutoff, now - 7 * 24 * HOUR])?;
        tx.execute("DELETE FROM sessions WHERE expires_at<?1", [now])?;
        tx.execute("DELETE FROM jobs WHERE status IN ('done','failed') AND finished_at<?1", [now - 7 * 24 * HOUR])?;
        tx.execute("DELETE FROM activity WHERE created_at<?1", [now - 180 * 24 * HOUR])?;
        Ok(())
    })?;
    ctx.login_failures
        .lock()
        .unwrap()
        .retain(|_, (_, at)| now - *at < HOUR);

    // Daily copy of Hosty's own database. master.key is deliberately not included.
    let dir = ctx.cfg.path("snapshots");
    let today = dir.join(format!("hosty-{}.db", &util::compact_timestamp(now)[..8]));
    if !today.exists() {
        ctx.db.snapshot(&today)?;
        let mut files: Vec<_> = std::fs::read_dir(&dir)?
            .flatten()
            .map(|e| e.path())
            .collect();
        files.sort();
        for old in files.iter().rev().skip(7) {
            std::fs::remove_file(old)?;
        }
    }
    Ok(())
}
