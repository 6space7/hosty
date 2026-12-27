//! Backups. Databases with a native dump tool are dumped online; everything else has its volumes
//! archived while the containers are briefly paused.
use crate::{app::Ctx, deploy, docker::Docker, engines, jobs, models::*, s3, util};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use tokio::io::AsyncReadExt;

const HELPER_IMAGE: &str = "caddy:2-alpine"; // already on every server

#[derive(Serialize, Deserialize)]
pub struct RestoreJob {
    pub backup_id: String,
    pub skip_safety_backup: bool,
}

pub fn local_path(ctx: &Ctx, b: &Backup) -> PathBuf {
    ctx.cfg
        .path("backups")
        .join(util::short(&b.service_id))
        .join(&b.file)
}

fn dump_of(service: &Service) -> Option<(&'static str, &'static str, &'static str)> {
    engines::find(service.config.engine.as_deref()?)?.dump
}

fn create(
    ctx: &Ctx,
    service: &Service,
    trigger: &str,
    destination: Option<&str>,
) -> Result<Backup> {
    let id = util::id("bak");
    let (method, ext) = dump_of(service).map_or(("volume", "tar.gz"), |d| ("dump", d.2));
    let file = format!(
        "{}-{}-{}.{ext}",
        service.slug,
        util::compact_timestamp(util::now()),
        util::short(&id)
    );
    ctx.db.exec(
        "INSERT INTO backups (id, service_id, status, method, trigger, file, destination_id, created_at) VALUES (?1,?2,'queued',?3,?4,?5,?6,?7)",
        rusqlite::params![id, service.id, method, trigger, file, destination, util::now()],
    )?;
    Ok(ctx
        .db
        .one("SELECT * FROM backups WHERE id=?1", [&id])?
        .expect("just inserted"))
}

pub fn request(
    ctx: &Ctx,
    service: &Service,
    trigger: &str,
    destination: Option<&str>,
) -> Result<Backup> {
    let b = create(ctx, service, trigger, destination)?;
    jobs::enqueue(ctx, "backup", &b.id, &service.id, 1)?;
    ctx.emit(
        "backup",
        Some(&service.project_id),
        Some(&service.id),
        Some(&b.id),
    );
    Ok(b)
}

fn load(ctx: &Ctx, id: &str) -> Result<Option<(Backup, Service)>> {
    let Some(b) = ctx
        .db
        .one::<Backup>("SELECT * FROM backups WHERE id=?1", [id])?
    else {
        return Ok(None);
    };
    Ok(ctx.db.service(&b.service_id)?.map(|s| (b, s)))
}

fn destination(ctx: &Ctx, b: &Backup) -> Result<Option<Destination>> {
    match &b.destination_id {
        Some(id) => ctx
            .db
            .one("SELECT * FROM backup_destinations WHERE id=?1", [id]),
        None => Ok(None),
    }
}

pub async fn run(ctx: &Ctx, id: &str) -> Result<()> {
    let Some((b, service)) = load(ctx, id)? else {
        return Ok(());
    };
    ctx.db
        .exec("UPDATE backups SET status='running' WHERE id=?1", [id])?;
    ctx.emit(
        "backup",
        Some(&service.project_id),
        Some(&service.id),
        Some(id),
    );
    let result = perform(ctx, &b, &service).await;
    let (status, error) = match &result {
        Ok(()) => ("ready", None),
        Err(e) => ("failed", Some(format!("{e:#}"))),
    };
    ctx.db.exec(
        "UPDATE backups SET status=?2, error=?3, finished_at=?4 WHERE id=?1",
        rusqlite::params![id, status, error, util::now()],
    )?;
    ctx.emit(
        "backup",
        Some(&service.project_id),
        Some(&service.id),
        Some(id),
    );
    match result {
        Ok(()) => {
            if b.trigger == "schedule" {
                prune(ctx, &service).await?;
            }
            Ok(())
        }
        Err(e) => {
            ctx.activity(
                "Hosty",
                "backup.failed",
                &format!("Backup of {} failed", service.name),
                Some(&service.project_id),
                Some(&service.id),
            );
            Err(e)
        }
    }
}

async fn running_container(ctx: &Ctx, service: &Service) -> Result<String> {
    let list = deploy::containers(ctx, service, true).await?;
    let c = list
        .iter()
        .find(|c| c["State"] == "running")
        .context("the service is not running")?;
    Ok(c["Id"].as_str().unwrap_or_default().to_string())
}

async fn perform(ctx: &Ctx, b: &Backup, service: &Service) -> Result<()> {
    let docker = ctx.docker_of(service)?;
    let path = local_path(ctx, b);
    tokio::fs::create_dir_all(path.parent().expect("has parent")).await?;
    let partial = path.with_extension("partial");
    let mut file = tokio::fs::File::create(&partial).await?;
    let result = match dump_of(service) {
        Some((dump, ..)) => {
            let container = running_container(ctx, service).await?;
            let r = docker
                .exec(
                    &container,
                    &[shell(dump), "-c", dump],
                    &[],
                    None::<&[u8]>,
                    &mut file,
                )
                .await?;
            if r.code == 0 {
                Ok(())
            } else {
                Err(anyhow::anyhow!("the dump failed: {}", r.stderr))
            }
        }
        None => archive(ctx, service, &docker, &mut file).await,
    };
    file.sync_all().await?;
    drop(file);
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&partial).await;
        return Err(e);
    }
    let size = tokio::fs::metadata(&partial).await?.len();
    if size == 0 {
        bail!("the backup is empty");
    }
    let sha = hash_file(&partial).await?;
    tokio::fs::rename(&partial, &path).await?;
    ctx.db.exec(
        "UPDATE backups SET size=?2, sha256=?3 WHERE id=?1",
        rusqlite::params![b.id, size as i64, sha],
    )?;
    if let Some(d) = destination(ctx, b)? {
        s3::put(ctx, &d, &b.file, &path, &sha).await?;
        tokio::fs::remove_file(&path).await?;
    }
    Ok(())
}

/// `pipefail` needs bash, which exactly the images using it provide.
fn shell(script: &str) -> &'static str {
    if script.contains("pipefail") {
        "bash"
    } else {
        "sh"
    }
}

async fn hash_file(path: &Path) -> Result<String> {
    let mut f = tokio::fs::File::open(path).await?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        let n = f.read(&mut buf).await?;
        if n == 0 {
            return Ok(hex::encode(hasher.finalize()));
        }
        hasher.update(&buf[..n]);
    }
}

/// Starts an idle container with every volume of the service mounted below /v.
async fn helper(ctx: &Ctx, service: &Service, docker: &Docker, readonly: bool) -> Result<String> {
    let volumes = docker
        .volumes(&[ctx.label(), format!("hosty.service={}", service.id)])
        .await?;
    if volumes.is_empty() {
        bail!("this service has no volumes to back up");
    }
    let mode = if readonly { ":ro" } else { "" };
    let binds: Vec<String> = volumes
        .iter()
        .filter_map(|v| v["Name"].as_str())
        .map(|n| format!("{n}:/v/{n}{mode}"))
        .collect();
    let spec = json!({
        "Image": HELPER_IMAGE, "Entrypoint": ["sleep", "86400"], "Cmd": [],
        "Labels": { "hosty.managed": ctx.cfg.namespace, "hosty.role": "helper" },
        "HostConfig": { "Binds": binds, "NetworkMode": "none", "Init": true }
    });
    let id = docker
        .create(
            &format!("{}-helper-{}", ctx.cfg.namespace, util::random(8)),
            spec,
        )
        .await?;
    if let Err(e) = docker.start(&id).await {
        let _ = docker.remove(&id).await;
        return Err(e);
    }
    Ok(id)
}

async fn archive(
    ctx: &Ctx,
    service: &Service,
    docker: &Docker,
    out: &mut tokio::fs::File,
) -> Result<()> {
    let containers: Vec<String> = deploy::containers(ctx, service, true)
        .await?
        .iter()
        .filter(|c| c["State"] == "running")
        .filter_map(|c| c["Id"].as_str().map(String::from))
        .collect();
    if let (Some(cmd), Some(c)) = (
        service
            .config
            .engine
            .as_deref()
            .and_then(engines::find)
            .and_then(|e| e.before_archive),
        containers.first(),
    ) {
        docker
            .exec_ok(c, &["sh", "-c", cmd], None)
            .await
            .context("preparing the database for backup")?;
    }
    let helper = helper(ctx, service, docker, true).await?;
    let mut paused = Vec::new();
    let result = async {
        for c in &containers {
            docker.pause(c, true).await?;
            paused.push(c);
        }
        let r = docker
            .exec(
                &helper,
                &["tar", "-C", "/v", "-czf", "-", "."],
                &[],
                None::<&[u8]>,
                out,
            )
            .await?;
        if r.code != 0 {
            bail!("archiving volumes failed: {}", r.stderr);
        }
        Ok(())
    }
    .await;
    for c in paused {
        if let Err(e) = docker.pause(c, false).await {
            tracing::error!("could not resume container {c}: {e:#}");
        }
    }
    let _ = docker.remove(&helper).await;
    result
}

pub async fn restore(ctx: &Ctx, payload: &str) -> Result<()> {
    let job: RestoreJob = serde_json::from_str(payload)?;
    let Some((b, service)) = load(ctx, &job.backup_id)? else {
        return Ok(());
    };
    let (project, svc) = (Some(service.project_id.as_str()), Some(service.id.as_str()));
    let result = restore_inner(ctx, &b, &service, job.skip_safety_backup).await;
    match &result {
        Ok(()) => {
            ctx.db.exec(
                "UPDATE backups SET restored_at=?2, error=NULL WHERE id=?1",
                rusqlite::params![b.id, util::now()],
            )?;
            ctx.activity(
                "Hosty",
                "backup.restored",
                &format!("{} was restored from a backup", service.name),
                project,
                svc,
            );
        }
        Err(e) => {
            ctx.db.exec(
                "UPDATE backups SET error=?2 WHERE id=?1",
                [&b.id, &format!("Restore failed: {e:#}")],
            )?;
            ctx.activity(
                "Hosty",
                "backup.restore_failed",
                &format!("Restoring {} failed", service.name),
                project,
                svc,
            );
        }
    }
    ctx.emit("backup", project, svc, Some(&b.id));
    result
}

async fn restore_inner(ctx: &Ctx, b: &Backup, service: &Service, skip_safety: bool) -> Result<()> {
    let docker = ctx.docker_of(service)?;
    let local = local_path(ctx, b);
    let remote = destination(ctx, b)?;
    let path = if local.exists() {
        local
    } else {
        let d = remote.as_ref().context("the backup file is missing")?;
        let path = ctx
            .cfg
            .path(&format!("backups/restore-{}", util::random(8)));
        s3::get(ctx, d, &b.file, &path).await?;
        path
    };
    let result = async {
        // Verify before touching anything: a damaged archive must not replace good data.
        if Some(hash_file(&path).await?) != b.sha256 {
            bail!("the backup file is damaged (checksum mismatch)");
        }
        if !skip_safety {
            let safety = create(ctx, service, "safety", None)?;
            run(ctx, &safety.id)
                .await
                .context("could not take a safety backup of the current data")?;
        }
        let file = tokio::fs::File::open(&path).await?;
        match dump_of(service) {
            Some((_, script, _)) => {
                let container = running_container(ctx, service).await?;
                let mut out = Vec::new();
                let r = docker
                    .exec(
                        &container,
                        &[shell(script), "-c", script],
                        &[],
                        Some(file),
                        &mut out,
                    )
                    .await?;
                if r.code != 0 {
                    bail!("{}", r.stderr);
                }
                Ok(())
            }
            None => restore_volumes(ctx, service, &docker, file).await,
        }
    }
    .await;
    if remote.is_some() {
        let _ = tokio::fs::remove_file(&path).await;
    }
    result
}

async fn restore_volumes(
    ctx: &Ctx,
    service: &Service,
    docker: &Docker,
    file: tokio::fs::File,
) -> Result<()> {
    let containers = deploy::containers(ctx, service, true).await?;
    let ids: Vec<&str> = containers
        .iter()
        .filter(|c| c["State"] == "running")
        .filter_map(|c| c["Id"].as_str())
        .collect();
    for id in &ids {
        docker.stop(id, 30).await?;
    }
    let result = async {
        let helper = helper(ctx, service, docker, false).await?;
        let script =
            "set -e; for d in /v/*; do find \"$d\" -mindepth 1 -delete; done; tar -C /v -xzf -";
        let mut out = Vec::new();
        let r = docker
            .exec(&helper, &["sh", "-c", script], &[], Some(file), &mut out)
            .await;
        let _ = docker.remove(&helper).await;
        let r = r?;
        if r.code != 0 {
            bail!("unpacking the backup failed: {}", r.stderr);
        }
        Ok(())
    }
    .await;
    for id in &ids {
        docker.start(id).await?;
    }
    result
}

pub async fn delete(ctx: &Ctx, b: &Backup) -> Result<()> {
    if let Some(d) = destination(ctx, b)? {
        s3::delete(ctx, &d, &b.file).await?;
    }
    match tokio::fs::remove_file(local_path(ctx, b)).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    ctx.db.exec("DELETE FROM backups WHERE id=?1", [&b.id])?;
    Ok(())
}

/// Applies the retention of the schedule. Manual backups are never removed automatically.
async fn prune(ctx: &Ctx, service: &Service) -> Result<()> {
    let keep: i64 = ctx
        .db
        .scalar(
            "SELECT keep FROM backup_schedules WHERE service_id=?1",
            [&service.id],
        )?
        .unwrap_or(7);
    let old: Vec<Backup> = ctx.db.all(
        "SELECT * FROM backups WHERE service_id=?1 AND trigger='schedule' AND status='ready' ORDER BY created_at DESC LIMIT -1 OFFSET ?2",
        rusqlite::params![service.id, keep.max(1)],
    )?;
    for b in old {
        delete(ctx, &b).await?;
    }
    Ok(())
}

/// Queues every backup whose schedule fired since the last look.
pub fn run_schedules(ctx: &Ctx) -> Result<()> {
    #[derive(Deserialize)]
    struct Row {
        service_id: String,
        cron: String,
        destination_id: Option<String>,
        last_run_at: Option<i64>,
    }
    let now = util::now();
    for r in ctx
        .db
        .all::<Row>("SELECT * FROM backup_schedules WHERE enabled=1", [])?
    {
        let Ok(cron) = util::Cron::parse(&r.cron) else {
            continue;
        };
        if cron.due_between(r.last_run_at.unwrap_or(now), now) {
            if let Some(service) = ctx
                .db
                .service(&r.service_id)?
                .filter(|s| s.desired_state == "running" && s.active_deployment_id.is_some())
            {
                request(ctx, &service, "schedule", r.destination_id.as_deref())?;
            }
        }
        ctx.db.exec(
            "UPDATE backup_schedules SET last_run_at=?2 WHERE service_id=?1",
            rusqlite::params![r.service_id, now],
        )?;
    }
    Ok(())
}
