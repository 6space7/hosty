//! The deployment pipeline: source → image → healthy containers → traffic.
//!
//! Traffic only moves after the new version is healthy, and every failure path leaves the previous
//! version serving.
pub mod build;
pub mod compose;
pub mod detect;
pub mod env;
pub mod log;

use crate::{app::Ctx, docker::Docker, engines, git, jobs, models::*, proxy, util};
use anyhow::{anyhow, bail, Context, Result};
use env::Env;
use log::DeployLog;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tokio_util::sync::CancellationToken;

/// Deployments per service whose images are kept for rollbacks.
const KEEP: usize = 5;

/// Everything needed to reproduce a release exactly. Stored encrypted.
#[derive(Serialize, Deserialize)]
struct Snapshot {
    config: ServiceConfig,
    env: Env,
    #[serde(default)]
    compose: Option<Value>,
}

pub struct Run<'a> {
    pub ctx: &'a Ctx,
    pub d: Deployment,
    pub service: Service,
    pub server: Server,
    pub docker: Docker,
    pub preview: Option<Preview>,
    pub log: DeployLog,
}

/// Creates a deployment and queues it. Queued webhook deployments it makes obsolete are canceled.
pub fn request(ctx: &Ctx, service: &Service, new: NewDeployment) -> Result<Deployment> {
    if matches!(new.trigger, "push" | "pull_request") {
        let stale: Vec<Deployment> = ctx.db.all(
            "SELECT * FROM deployments WHERE service_id=?1 AND preview_id IS ?2 AND status='queued' AND trigger IN ('push','pull_request')",
            rusqlite::params![service.id, new.preview_id],
        )?;
        for d in stale {
            finish(ctx, &d, "canceled", Some("Superseded by a newer commit"))?;
        }
    }
    let lock = new.preview_id.clone().unwrap_or_else(|| service.id.clone());
    let d = ctx.db.create_deployment(&service.id, new)?;
    jobs::enqueue(ctx, "deploy", &d.id, &lock, 1)?;
    ctx.emit(
        "deployment",
        Some(&service.project_id),
        Some(&service.id),
        Some(&d.id),
    );
    Ok(d)
}

fn finish(ctx: &Ctx, d: &Deployment, status: &str, error: Option<&str>) -> Result<()> {
    ctx.db.exec(
        "UPDATE deployments SET status=?2, error=?3, finished_at=?4 WHERE id=?1",
        rusqlite::params![d.id, status, error, util::now()],
    )?;
    let project = ctx.db.service(&d.service_id)?.map(|s| s.project_id);
    ctx.emit(
        "deployment",
        project.as_deref(),
        Some(&d.service_id),
        Some(&d.id),
    );
    Ok(())
}

pub fn cancel(ctx: &Ctx, d: &Deployment) -> Result<bool> {
    if let Some(token) = ctx.cancels.lock().unwrap().get(&d.id) {
        token.cancel();
        return Ok(true);
    }
    if d.status == "queued" {
        finish(ctx, d, "canceled", None)?;
        return Ok(true);
    }
    Ok(false)
}

pub async fn run(ctx: &Ctx, id: &str) -> Result<()> {
    let Some(d) = ctx.db.deployment(id)? else {
        return Ok(());
    };
    if d.finished() {
        return Ok(());
    }
    let service = ctx
        .db
        .service(&d.service_id)?
        .context("service not found")?;
    if service.desired_state == "deleting" {
        return finish(ctx, &d, "canceled", None);
    }
    let server = ctx.server_of(&service)?;
    let preview = d
        .preview_id
        .as_deref()
        .map(|p| ctx.db.preview(p))
        .transpose()?
        .flatten();
    if d.preview_id.is_some() && preview.is_none() {
        return finish(ctx, &d, "canceled", Some("The pull request was closed"));
    }
    let active = preview
        .as_ref()
        .map_or(&service.active_deployment_id, |p| &p.active_deployment_id);
    if active.as_deref() == Some(id) {
        // Interrupted after going live: only the bookkeeping is missing.
        return finish(ctx, &d, "ready", None);
    }
    let run = Run {
        docker: ctx.docker(&server),
        log: DeployLog::open(&ctx.cfg.deployment_log(id))?,
        ctx,
        d,
        service,
        server,
        preview,
    };
    if run.d.started_at.is_some() {
        run.log
            .info("Hosty restarted during this deployment; starting it again");
        run.remove_own_containers().await;
    }
    let token = CancellationToken::new();
    ctx.cancels.lock().unwrap().insert(id.into(), token.clone());
    ctx.db.exec(
        "UPDATE deployments SET started_at=?2 WHERE id=?1",
        rusqlite::params![id, util::now()],
    )?;
    let workspace = ctx.cfg.path(&format!("builds/{}", util::short(id)));
    let _ = tokio::fs::remove_dir_all(&workspace).await;
    run.report("pending").await;

    let result = run.pipeline(&workspace, &token).await;
    ctx.cancels.lock().unwrap().remove(id);
    let _ = tokio::fs::remove_file(ctx.cfg.path(&format!("uploads/{}.tgz", util::short(id)))).await;

    let (what, name) = match &run.preview {
        Some(p) => (
            format!("Preview #{} of {}", p.number, run.service.name),
            &run.service,
        ),
        None => (run.service.name.clone(), &run.service),
    };
    let (project, svc) = (Some(name.project_id.as_str()), Some(name.id.as_str()));
    let actor = run.d.created_by.clone().unwrap_or_else(|| "Hosty".into());
    match result {
        Ok(()) => {
            finish(ctx, &run.d, "ready", None)?;
            ctx.activity(
                &actor,
                "deployment.ready",
                &format!("{what} was deployed"),
                project,
                svc,
            );
            run.report("success").await;
        }
        Err(e) => {
            let canceled = token.is_cancelled();
            let message = format!("{e:#}");
            run.log.error(if canceled {
                "Deployment canceled"
            } else {
                &message
            });
            run.remove_own_containers().await;
            let _ = tokio::fs::remove_dir_all(&workspace).await;
            finish(
                ctx,
                &run.d,
                if canceled { "canceled" } else { "failed" },
                (!canceled).then_some(&message),
            )?;
            if !canceled {
                ctx.activity(
                    &actor,
                    "deployment.failed",
                    &format!("{what} failed to deploy"),
                    project,
                    svc,
                );
            }
            run.report("failure").await;
        }
    }
    if let Err(e) = run.collect_garbage().await {
        tracing::warn!("cleanup after {id}: {e:#}");
    }
    Ok(())
}

impl Run<'_> {
    fn status(&self, status: &str) -> Result<()> {
        self.ctx.db.exec(
            "UPDATE deployments SET status=?2 WHERE id=?1",
            [&self.d.id, status],
        )?;
        self.ctx.emit(
            "deployment",
            Some(&self.service.project_id),
            Some(&self.service.id),
            Some(&self.d.id),
        );
        Ok(())
    }

    pub fn labels(&self) -> Vec<(&'static str, String)> {
        vec![
            ("hosty.managed", self.ctx.cfg.namespace.clone()),
            ("hosty.project", self.service.project_id.clone()),
            ("hosty.service", self.service.id.clone()),
            ("hosty.deployment", self.d.id.clone()),
            (
                "hosty.preview",
                self.preview
                    .as_ref()
                    .map(|p| p.id.clone())
                    .unwrap_or_default(),
            ),
        ]
    }

    async fn remove_own_containers(&self) {
        if self.service.kind == "compose" {
            return; // Compose replaces containers in place; there is no separate set to remove
        }
        let label = format!("hosty.deployment={}", self.d.id);
        for c in self
            .docker
            .list(&[self.ctx.label(), label])
            .await
            .unwrap_or_default()
        {
            let _ = self
                .docker
                .remove(c["Id"].as_str().unwrap_or_default())
                .await;
        }
    }

    /// Copies the last output of a failing container into the deployment log.
    pub async fn tail_container(&self, id: &str) {
        if let Ok(mut rx) = self.docker.logs(id, "60", None, false).await {
            self.log.step("Last output of the container");
            while let Some(line) = rx.recv().await {
                self.log.out(&line.text);
            }
        }
    }

    async fn pipeline(&self, workspace: &std::path::Path, token: &CancellationToken) -> Result<()> {
        // Canceling drops the future, which kills child processes. Once traffic starts to move the
        // deployment can no longer be canceled.
        let cancellable = |f| async move {
            tokio::select! {
                r = f => r,
                _ = token.cancelled() => Err(anyhow!("canceled")),
            }
        };
        let prepared = cancellable(Box::pin(self.prepare(workspace))
            as std::pin::Pin<Box<dyn std::future::Future<Output = Result<_>> + Send>>)
        .await?;
        if self.service.kind == "compose" {
            return self.release_compose(prepared, workspace).await;
        }
        self.release(prepared, token).await
    }

    fn target(&self) -> &'static str {
        if self.preview.is_some() {
            "preview"
        } else {
            "production"
        }
    }

    fn public_url(&self) -> Result<Option<String>> {
        match &self.preview {
            Some(p) => Ok(p.url.clone()),
            None => self.ctx.db.primary_url(&self.service.id),
        }
    }

    /// Fetches the source and produces an image, or reuses the one of an earlier deployment.
    async fn prepare(&self, workspace: &std::path::Path) -> Result<Release> {
        self.status("building")?;
        self.docker
            .ping()
            .await
            .with_context(|| format!("Server {} is not reachable", self.server.name))?;
        if let Some(sealed) = &self.d.snapshot_enc {
            self.log
                .step("Reusing the release of an earlier deployment");
            let s: Snapshot = serde_json::from_str(&self.ctx.vault.unseal(sealed)?)?;
            self.log.mask(s.env.values());
            let image = self.d.image.clone();
            if let Some(image) = image.as_deref().filter(|_| s.compose.is_none()) {
                self.ensure_image(image).await?;
            }
            return Ok(Release {
                config: s.config,
                env: s.env,
                image,
                compose: s.compose,
            });
        }
        let config = self.service.config.clone();
        let mut env = env::resolve(self.ctx, &self.service, self.target())?;
        self.log.mask(env.values());
        if self.service.kind != "database" {
            if let Some(url) = self.public_url()? {
                env.entry("HOSTY_PUBLIC_URL".into()).or_insert(url);
            }
        }
        if let (Some(image), true) = (&self.d.image, self.service.kind != "compose") {
            self.log.step("Restarting with current settings");
            self.ensure_image(image).await?;
            return Ok(Release {
                config,
                env,
                image: Some(image.clone()),
                compose: None,
            });
        }
        let root = match &config.source {
            Source::Image { image } => {
                self.log.step(&format!("Pulling {image}"));
                let pulled = self
                    .docker
                    .pull(image, self.ctx.registry_auth(image)?, |l| self.log.out(l))
                    .await;
                let local = self.docker.image(image).await?;
                match (pulled, &local) {
                    (Err(e), None) => return Err(e.context(format!("Could not pull {image}"))),
                    (Err(e), Some(_)) => self
                        .log
                        .info(&format!("Using the copy already on the server ({e:#})")),
                    _ => {}
                }
                // Pin the digest, so a rollback returns to these exact bits even if the tag moved.
                let digest = local
                    .as_ref()
                    .and_then(|i| i["RepoDigests"][0].as_str())
                    .map(String::from);
                return Ok(Release {
                    config: config.clone(),
                    env,
                    image: Some(digest.unwrap_or_else(|| image.clone())),
                    compose: None,
                });
            }
            Source::Git { url, root, .. } => {
                self.log
                    .step(&format!("Fetching {}", git::without_login(url)));
                let commit = git::checkout(
                    self.ctx,
                    &config.source,
                    self.d.commit_sha.as_deref().or(self.d.branch.as_deref()),
                    workspace,
                )
                .await?;
                self.log.info(&format!(
                    "{} {}",
                    &commit.sha[..commit.sha.len().min(8)],
                    commit.message
                ));
                self.ctx.db.exec(
                    "UPDATE deployments SET branch=coalesce(branch,?2), commit_sha=?3, commit_message=?4, commit_author=?5 WHERE id=?1",
                    [&self.d.id, &commit.branch, &commit.sha, &commit.message, &commit.author],
                )?;
                // The deployment page shows the commit while the build is still running.
                self.ctx.emit(
                    "deployment",
                    Some(&self.service.project_id),
                    Some(&self.service.id),
                    Some(&self.d.id),
                );
                env.entry("HOSTY_GIT_COMMIT_SHA".into())
                    .or_insert(commit.sha);
                root.clone()
            }
            Source::Upload => {
                let archive = self
                    .ctx
                    .cfg
                    .path(&format!("uploads/{}.tgz", util::short(&self.d.id)));
                if !archive.exists() {
                    bail!("This application is deployed from your computer. Run `hosty up` in its directory.");
                }
                self.log.step("Unpacking source");
                tokio::fs::create_dir_all(workspace).await?;
                let mut tar = tokio::process::Command::new("tar");
                tar.args(["--no-same-owner", "-xzf"])
                    .arg(&archive)
                    .arg("-C")
                    .arg(workspace);
                if !self.log.command(tar).await? {
                    bail!("The uploaded archive could not be unpacked");
                }
                build::refuse_links(workspace, &self.ctx.cfg.data_dir).await?;
                String::new()
            }
            Source::Inline => {
                tokio::fs::create_dir_all(workspace).await?;
                String::new()
            }
        };
        if self.service.kind == "compose" {
            let compose = self.prepare_compose(workspace, &root, &env).await?;
            return Ok(Release {
                config,
                env,
                image: None,
                compose: Some(compose),
            });
        }
        let tag = format!(
            "{}/{}:{}",
            self.ctx.cfg.namespace,
            self.service.slug,
            util::short(&self.d.id)
        );
        let build = build::Build {
            ctx: self.ctx,
            docker: &self.docker,
            log: &self.log,
            service: &self.service,
            env: &env,
            tag: &tag,
        };
        build.run(workspace, &root).await?;
        let _ = tokio::fs::remove_dir_all(workspace).await;
        Ok(Release {
            config,
            env,
            image: Some(tag),
            compose: None,
        })
    }

    async fn ensure_image(&self, image: &str) -> Result<()> {
        if self.docker.image(image).await?.is_some() {
            return Ok(());
        }
        if image.starts_with(&format!("{}/", self.ctx.cfg.namespace)) {
            bail!("The image of this deployment is no longer on the server. Deploy again to rebuild it.");
        }
        self.docker
            .pull(image, self.ctx.registry_auth(image)?, |l| self.log.out(l))
            .await
    }

    async fn prepare_compose(
        &self,
        workspace: &std::path::Path,
        root: &str,
        env: &Env,
    ) -> Result<Value> {
        let dir = build::inside(workspace, root)?;
        let file = match (
            &self.service.config.compose,
            &self.service.config.compose_file,
        ) {
            (Some(text), _) => {
                let path = dir.join("compose.yaml");
                build::write_new(&path, text).await?;
                path
            }
            (None, Some(name)) if !name.is_empty() => build::inside(&dir, name)?,
            _ => detect::COMPOSE_FILES
                .iter()
                .find_map(|f| build::inside(&dir, f).ok())
                .context("No Compose file was found in the repository")?,
        };
        self.log.step("Reading Compose file");
        let mut config = compose::normalise(self, &dir, &file, env).await?;
        let domains = self.ctx.db.domains(&self.service.id)?;
        let chosen = domains
            .iter()
            .find_map(|d| Some((d.target_service.clone()?, d.target_port?)));
        let main = chosen.or_else(|| compose::main_service(&config));
        if let Some((name, port)) = &main {
            if domains.is_empty() {
                add_generated_domain(self.ctx, &self.service, &self.server, Some((name, *port)))?;
            } else {
                self.ctx.db.exec(
                    "UPDATE domains SET target_service=coalesce(target_service,?2), target_port=coalesce(target_port,?3) WHERE service_id=?1",
                    rusqlite::params![self.service.id, name, port],
                )?;
            }
        }
        compose::transform(self, &mut config, main.as_ref().map(|(n, _)| n.as_str()))?;
        if compose::mounts_workspace(&config, workspace) && !self.server.is_local {
            bail!("This Compose file mounts files from the repository, which is only possible on the server Hosty runs on. Copy them into an image instead.");
        }
        compose::build(self, &config, env).await?;
        Ok(config)
    }

    fn snapshot(&self, r: &Release) -> Result<String> {
        let s = Snapshot {
            config: r.config.clone(),
            env: r.env.clone(),
            compose: r.compose.clone(),
        };
        Ok(self.ctx.vault.seal(&serde_json::to_string(&s)?))
    }

    async fn ensure_network(&self) -> Result<String> {
        let network = self.ctx.network(&self.service.project_id);
        self.docker
            .ensure_network(&network, json!({ "hosty.managed": self.ctx.cfg.namespace }))
            .await?;
        let proxy = proxy::container(self.ctx);
        if let Err(e) = self.docker.connect(&network, &proxy).await {
            tracing::warn!("reconnecting proxy: {e:#}");
            proxy::ensure(self.ctx, &self.server).await?;
        }
        Ok(network)
    }

    async fn release_compose(&self, r: Release, workspace: &std::path::Path) -> Result<()> {
        self.status("deploying")?;
        self.ensure_network().await?;
        let config = r.compose.as_ref().expect("compose release");
        let containers = compose::up(self, config).await?;
        self.wait_answering(&r, &containers).await?;
        self.go_live(&r, &containers, None).await?;
        if !compose::mounts_workspace(config, workspace) {
            let _ = tokio::fs::remove_dir_all(workspace).await;
        }
        Ok(())
    }

    async fn release(&self, r: Release, token: &CancellationToken) -> Result<()> {
        self.status("deploying")?;
        let network = self.ensure_network().await?;
        let image = r.image.clone().context("no image to deploy")?;
        let info = self
            .docker
            .image(&image)
            .await?
            .context("the image disappeared from the server")?;
        let engine = r.config.engine.as_deref().and_then(engines::find);
        let exposed = info["Config"]["ExposedPorts"]
            .as_object()
            .and_then(|p| p.keys().next()?.split('/').next()?.parse().ok());
        let port = engine
            .map(|e| e.port)
            .or(r.config.port)
            .or(r.env.get("PORT").and_then(|p| p.parse().ok()))
            .or(exposed)
            .unwrap_or(3000);

        // Previews never touch production volumes.
        let volumes = if self.preview.is_some() {
            vec![]
        } else {
            self.ctx.db.volumes(&self.service.id)?
        };
        for v in &volumes {
            let labels = json!({ "hosty.managed": self.ctx.cfg.namespace, "hosty.service": self.service.id });
            self.docker.ensure_volume(&v.name, labels).await?;
        }
        let railpack = info["Config"]["Labels"]["hosty.builder"] == "railpack";
        let spec = self.container_spec(&r, &image, port, &network, &volumes, engine, railpack);

        if let Some(cmd) = r
            .config
            .release_command
            .as_deref()
            .filter(|c| !c.trim().is_empty())
        {
            self.release_command(cmd, &spec, token).await?;
        }

        let public = self
            .preview
            .is_none()
            .then_some(r.config.public_port)
            .flatten();
        let recreate = match r.config.strategy {
            Strategy::Recreate => true,
            Strategy::Rolling => public.is_some(), // two containers cannot share a host port
            Strategy::Auto => !volumes.is_empty() || public.is_some(),
        };
        let old = self.previous_containers().await?;
        if recreate && !old.is_empty() {
            self.log.step("Stopping the previous version");
            for (id, _) in &old {
                self.docker.stop(id, 20).await?;
            }
        }
        let result = self.start_and_switch(&r, spec, port, engine, token).await;
        if let Err(e) = result {
            self.remove_own_containers().await;
            if recreate && !old.is_empty() {
                self.log.info("Restoring the previous version");
                for (id, was_running) in &old {
                    if *was_running {
                        self.docker
                            .start(id)
                            .await
                            .context("could not restart the previous version")?;
                    }
                }
            }
            return Err(e);
        }
        if !old.is_empty() {
            if !recreate {
                // Let requests that are already in flight finish before stopping their container.
                tokio::time::sleep(Duration::from_secs(3)).await;
            }
            self.log.info("Removing the previous version");
            for (id, _) in &old {
                let _ = self.docker.stop(id, 20).await;
                self.docker.remove(id).await?;
            }
        }
        Ok(())
    }

    /// Containers of earlier deployments with the same target, and whether they were running.
    async fn previous_containers(&self) -> Result<Vec<(String, bool)>> {
        let preview = self
            .preview
            .as_ref()
            .map(|p| p.id.as_str())
            .unwrap_or_default();
        let labels = [
            self.ctx.label(),
            format!("hosty.service={}", self.service.id),
            format!("hosty.preview={preview}"),
        ];
        let all = self.docker.list(&labels).await?;
        Ok(all
            .iter()
            // `label=x=` also matches any value of x on some engine versions, so compare again.
            .filter(|c| {
                c["Labels"]["hosty.preview"] == preview
                    && c["Labels"]["hosty.deployment"] != self.d.id.as_str()
            })
            .filter_map(|c| Some((c["Id"].as_str()?.to_string(), c["State"] == "running")))
            .collect())
    }

    #[allow(clippy::too_many_arguments)]
    fn container_spec(
        &self,
        r: &Release,
        image: &str,
        port: u16,
        network: &str,
        volumes: &[Volume],
        engine: Option<&engines::Engine>,
        railpack: bool,
    ) -> Value {
        let mut env: Vec<String> = r.env.iter().map(|(k, v)| format!("{k}={v}")).collect();
        if r.config.http && engine.is_none() && !r.env.contains_key("PORT") {
            env.push(format!("PORT={port}"));
        }
        let mut labels: serde_json::Map<String, Value> = self
            .labels()
            .into_iter()
            .map(|(k, v)| (k.into(), v.into()))
            .collect();
        labels.insert("hosty.role".into(), "app".into());
        let alias = match &self.preview {
            Some(p) => format!("{}-pr-{}", self.service.slug, p.number),
            None => self.service.slug.clone(),
        };
        let built = !matches!(r.config.source, Source::Image { .. });
        let mut host = json!({
            "NetworkMode": network,
            // Turned on once healthy; until then a crash must stay visible with its exit code.
            "RestartPolicy": { "Name": "no" },
            // Far more than any service needs, and few enough that a runaway one spares the others.
            "PidsLimit": 4096,
            "LogConfig": { "Type": "local", "Config": { "max-size": "10m", "max-file": "3" } },
            "Binds": volumes.iter().map(|v| format!("{}:{}", v.name, v.mount_path)).collect::<Vec<_>>(),
        });
        if built {
            // Third-party images may rely on being PID 1 or on setuid helpers; our own builds do not.
            host["Init"] = true.into();
            host["SecurityOpt"] = json!(["no-new-privileges"]);
        }
        if let Some(mb) = r.config.memory_mb {
            host["Memory"] = (u64::from(mb) << 20).into();
            host["MemorySwap"] = (u64::from(mb) << 20).into();
        }
        if let Some(cpus) = r.config.cpus {
            host["NanoCpus"] = ((cpus * 1e9) as u64).into();
        }
        let mut spec = json!({
            "Image": image, "Env": env, "Labels": labels,
            "NetworkingConfig": { "EndpointsConfig": { network: { "Aliases": [alias] } } },
        });
        if let Some(public) = r.config.public_port.filter(|_| self.preview.is_none()) {
            let key = format!("{port}/tcp");
            spec["ExposedPorts"] = json!({ &key: {} });
            host["PortBindings"] = json!({ key: [{ "HostPort": public.to_string() }] });
        }
        spec["HostConfig"] = host;
        // Railpack bakes the start command into the image; for others it replaces the default one.
        let custom = r
            .config
            .start_command
            .as_deref()
            .filter(|c| !c.trim().is_empty() && !railpack);
        if let Some(cmd) = engine.and_then(|e| e.command).or(custom) {
            spec["Entrypoint"] = json!(["/bin/sh", "-c"]);
            spec["Cmd"] = json!([cmd]);
        }
        spec
    }

    async fn release_command(
        &self,
        cmd: &str,
        spec: &Value,
        token: &CancellationToken,
    ) -> Result<()> {
        self.log.step(&format!("Running release command: {cmd}"));
        let mut spec = spec.clone();
        spec["Entrypoint"] = json!(["/bin/sh", "-c"]);
        spec["Cmd"] = json!([cmd]);
        spec["Labels"]["hosty.role"] = "release".into();
        spec["HostConfig"]["PortBindings"] = json!({});
        spec["NetworkingConfig"] = json!({}); // must not answer on the service's DNS name
        let name = format!(
            "{}-{}-{}-release",
            self.ctx.cfg.namespace,
            self.service.slug,
            util::short(&self.d.id)
        );
        let id = self.docker.create(&name, spec).await?;
        self.docker.start(&id).await?;
        let follow = async {
            let mut rx = self.docker.logs(&id, "all", None, true).await?;
            while let Some(line) = rx.recv().await {
                self.log.out(&line.text);
            }
            self.docker.wait(&id).await
        };
        let code = tokio::select! {
            r = tokio::time::timeout(Duration::from_secs(1800), follow) => r.map_err(|_| anyhow!("The release command ran longer than 30 minutes"))??,
            _ = token.cancelled() => bail!("canceled"),
        };
        self.docker.remove(&id).await?;
        if code != 0 {
            bail!("The release command failed with exit code {code}");
        }
        Ok(())
    }

    async fn start_and_switch(
        &self,
        r: &Release,
        spec: Value,
        port: u16,
        engine: Option<&engines::Engine>,
        token: &CancellationToken,
    ) -> Result<()> {
        let replicas =
            if engine.is_some() || self.preview.is_some() || r.config.public_port.is_some() {
                1
            } else {
                r.config.replicas.clamp(1, 20)
            };
        self.log.step(&if replicas == 1 {
            "Starting container".into()
        } else {
            format!("Starting {replicas} containers")
        });
        let mut names = Vec::new();
        for i in 0..replicas {
            let name = format!(
                "{}-{}-{}-{i}",
                self.ctx.cfg.namespace,
                self.service.slug,
                util::short(&self.d.id)
            );
            let id = self.docker.create(&name, spec.clone()).await?;
            self.docker.start(&id).await?;
            names.push(name);
        }
        self.log.step("Checking health");
        let checks = async {
            for name in &names {
                self.wait_healthy(name, r, port, engine).await?;
            }
            anyhow::Ok(())
        };
        tokio::select! {
            r = checks => r?,
            _ = token.cancelled() => bail!("canceled"),
        }
        for name in &names {
            self.docker.keep_running(name).await?;
        }
        self.go_live(r, &names, Some(port)).await
    }

    /// A stack without health checks counts as running long before its web server listens.
    async fn wait_answering(&self, r: &Release, containers: &[String]) -> Result<()> {
        let deadline = tokio::time::Instant::now()
            + Duration::from_secs(u64::from(r.config.health_timeout.max(60)));
        for d in self.ctx.db.domains(&self.service.id)? {
            let (Some(target), Some(port), None) = (d.target_service, d.target_port, d.redirect_to)
            else {
                continue;
            };
            let Some(name) = containers
                .iter()
                .find_map(|c| c.strip_prefix(&format!("{target}=")))
            else {
                self.log.info(&format!(
                    "{} points to “{target}”, which is not running",
                    d.host
                ));
                continue;
            };
            while proxy::probe(self.ctx, &self.docker, name, port, None)
                .await
                .is_err()
            {
                if tokio::time::Instant::now() > deadline {
                    self.tail_container(name).await;
                    bail!("{target} is running but nothing listens on port {port}. Check the port of {} under Domains.", d.host);
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
        }
        Ok(())
    }

    async fn wait_healthy(
        &self,
        name: &str,
        r: &Release,
        port: u16,
        engine: Option<&engines::Engine>,
    ) -> Result<()> {
        let started = tokio::time::Instant::now();
        let timeout = Duration::from_secs(u64::from(r.config.health_timeout.clamp(5, 1800)));
        let path = r.config.health_path.as_deref().filter(|p| !p.is_empty());
        loop {
            let info = self.docker.inspect(name).await?;
            let state = &info["State"];
            if matches!(state["Status"].as_str(), Some("exited" | "dead")) {
                let oom = state["OOMKilled"] == true;
                self.tail_container(name).await;
                if oom {
                    bail!("The application ran out of memory while starting. Raise its memory limit in Settings.");
                }
                bail!("The application exited while starting (exit code {}). The log shows its last output.", state["ExitCode"]);
            }
            let result = if let Some(e) = engine {
                match proxy::probe(self.ctx, &self.docker, name, port, None).await {
                    Ok(()) => self
                        .docker
                        .exec_ok(name, &["sh", "-c", e.health], None)
                        .await
                        .map(drop),
                    e => e,
                }
            } else if !r.config.http {
                if started.elapsed() > Duration::from_secs(5) {
                    Ok(())
                } else {
                    Err(anyhow!("starting"))
                }
            } else {
                proxy::probe(self.ctx, &self.docker, name, port, path).await
            };
            // An image that ships its own health check gets the last word.
            let own = state["Health"]["Status"]
                .as_str()
                .is_none_or(|h| h == "healthy" || h == "none");
            match result {
                Ok(()) if own => {
                    self.log.info(&format!(
                        "Healthy after {:.1}s",
                        started.elapsed().as_secs_f32()
                    ));
                    return Ok(());
                }
                _ if started.elapsed() < timeout => {}
                Ok(()) => bail!(
                    "The image's own health check did not pass within {}s",
                    timeout.as_secs()
                ),
                Err(e) => {
                    self.tail_container(name).await;
                    match (engine, path) {
                        (None, Some(path)) => bail!("GET {path} on port {port} did not succeed within {}s ({e})", timeout.as_secs()),
                        (None, None) => bail!("Nothing is listening on port {port} after {}s. Make sure the application binds to 0.0.0.0 and the PORT variable, or change the port in Settings.", timeout.as_secs()),
                        _ => bail!("The database did not become ready within {}s ({e})", timeout.as_secs()),
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(if started.elapsed().as_secs() < 5 {
                400
            } else {
                1500
            }))
            .await;
        }
    }

    /// Records the release and moves traffic; undone as a whole when the proxy refuses it.
    async fn go_live(&self, r: &Release, containers: &[String], port: Option<u16>) -> Result<()> {
        let (table, owner) = match &self.preview {
            Some(p) => ("previews", &p.id),
            None => ("services", &self.service.id),
        };
        let snapshot = self.snapshot(r)?;
        let previous: Option<String> = self.ctx.db.scalar(
            &format!("SELECT active_deployment_id FROM {table} WHERE id=?1"),
            [owner],
        )?;
        self.ctx.db.tx(|tx| {
            tx.execute(
                "UPDATE deployments SET image=?2, containers=?3, port=?4, snapshot_enc=?5 WHERE id=?1",
                rusqlite::params![self.d.id, r.image, serde_json::to_string(containers)?, port, snapshot],
            )?;
            tx.execute(&format!("UPDATE {table} SET active_deployment_id=?2 WHERE id=?1"), [owner, &self.d.id])?;
            if self.preview.is_none() {
                tx.execute("UPDATE services SET desired_state='running' WHERE id=?1 AND desired_state='stopped'", [owner])?;
            }
            Ok(())
        })?;
        if self.service.kind != "database" {
            self.log.step("Switching traffic");
            if let Err(e) = proxy::sync(self.ctx, &self.server.id).await {
                self.ctx.db.exec(
                    &format!("UPDATE {table} SET active_deployment_id=?2 WHERE id=?1"),
                    rusqlite::params![owner, previous],
                )?;
                return Err(e);
            }
            if let Some(url) = self.public_url()? {
                self.log.info(&format!("Live at {url}"));
            }
        }
        self.ctx.emit(
            "service",
            Some(&self.service.project_id),
            Some(&self.service.id),
            None,
        );
        Ok(())
    }

    /// Commit status and preview comment. Best effort: the provider being down must not matter.
    async fn report(&self, state: &str) {
        let Ok(Some(d)) = self.ctx.db.deployment(&self.d.id) else {
            return;
        };
        let dashboard = format!("{}/d/{}", self.ctx.dashboard_url(), d.id);
        let live = self
            .public_url()
            .ok()
            .flatten()
            .filter(|_| state == "success");
        if let Err(e) = git::commit_status(
            self.ctx,
            &self.service,
            &d,
            state,
            live.as_deref().unwrap_or(&dashboard),
        )
        .await
        {
            tracing::warn!("commit status: {e:#}");
        }
        let Some(p) = &self.preview else { return };
        let Ok(Some(p)) = self.ctx.db.preview(&p.id) else {
            return;
        };
        let line = match state {
            "success" => format!("✅ Ready: {}", p.url.as_deref().unwrap_or("deployed")),
            "failure" => "❌ Failed".into(),
            _ => "⏳ Building".into(),
        };
        let text = format!(
            "**{}** preview\n\n{line}\n\n[View deployment]({dashboard})",
            self.service.name
        );
        if let Err(e) = git::preview_comment(self.ctx, &self.service, &p, &text).await {
            tracing::warn!("preview comment: {e:#}");
        }
    }

    /// Removes images and retained checkouts that no rollback can reach any more.
    async fn collect_garbage(&self) -> Result<()> {
        let all: Vec<Deployment> = self.ctx.db.all(
            "SELECT * FROM deployments WHERE service_id=?1 ORDER BY created_at DESC",
            [&self.service.id],
        )?;
        let mut keep: Vec<&str> = Vec::new();
        let service = self.ctx.db.service(&self.service.id)?;
        let previews: Vec<Preview> = self.ctx.db.all(
            "SELECT * FROM previews WHERE service_id=?1",
            [&self.service.id],
        )?;
        let active: Vec<String> = service
            .and_then(|s| s.active_deployment_id)
            .into_iter()
            .chain(previews.into_iter().filter_map(|p| p.active_deployment_id))
            .collect();
        for d in &all {
            let recent = d.preview_id.is_none() && d.status == "ready" && keep.len() < KEEP;
            if recent || !d.finished() || active.contains(&d.id) {
                keep.push(&d.id);
            }
        }
        // A rollback runs the images its source built, however often that is repeated.
        let mut kept_ids: Vec<&str> = keep.clone();
        for id in &keep {
            let mut at = all.iter().find(|d| d.id == *id);
            while let Some(source) = at.filter(|d| {
                d.trigger == "rollback"
                    || d.image
                        .as_deref()
                        .is_some_and(|i| !i.ends_with(util::short(&d.id)))
            }) {
                at = all
                    .iter()
                    .find(|d| Some(&d.id) == source.source_deployment_id.as_ref());
                kept_ids.extend(at.map(|d| d.id.as_str()));
            }
        }
        let dead: Vec<&str> = all
            .iter()
            .map(|d| d.id.as_str())
            .filter(|id| !kept_ids.contains(id))
            .collect();
        for d in all.iter().filter(|d| !keep.contains(&d.id.as_str())) {
            if !kept_ids.contains(&d.id.as_str()) {
                let _ = tokio::fs::remove_dir_all(
                    self.ctx.cfg.path(&format!("builds/{}", util::short(&d.id))),
                )
                .await;
            }
            self.ctx.db.exec(
                "UPDATE deployments SET snapshot_enc=NULL WHERE id=?1",
                [&d.id],
            )?;
        }
        remove_images(self.ctx, &self.docker, &dead).await
    }
}

struct Release {
    config: ServiceConfig,
    env: Env,
    image: Option<String>,
    compose: Option<Value>,
}

pub fn add_generated_domain(
    ctx: &Ctx,
    service: &Service,
    server: &Server,
    target: Option<(&str, u16)>,
) -> Result<()> {
    let taken = |host: &str| {
        Ok::<_, anyhow::Error>(
            ctx.db
                .scalar::<i64>("SELECT 1 FROM domains WHERE host=?1", [host])?
                .is_some(),
        )
    };
    let (mut host, tls) = ctx.generated_host(server, &service.slug);
    if taken(&host)? {
        host = ctx
            .generated_host(server, &format!("{}-{}", service.slug, util::random(5)))
            .0;
    }
    ctx.db.exec(
        "INSERT INTO domains (id, service_id, host, tls, target_service, target_port, generated, created_at) VALUES (?1,?2,?3,?4,?5,?6,1,?7)",
        rusqlite::params![util::id("dom"), service.id, host, tls, target.map(|t| t.0), target.map(|t| t.1), util::now()],
    )?;
    Ok(())
}

/// Containers belonging to a service. `production` leaves previews out.
pub async fn containers(ctx: &Ctx, service: &Service, production: bool) -> Result<Vec<Value>> {
    let labels = [ctx.label(), format!("hosty.service={}", service.id)];
    let mut list = ctx.docker_of(service)?.list(&labels).await?;
    list.retain(|c| {
        c["Labels"]["hosty.role"] != "release"
            && (!production || c["Labels"]["hosty.preview"] == "")
    });
    list.sort_by_key(|c| c["Names"][0].as_str().unwrap_or_default().to_string());
    Ok(list)
}

pub async fn set_running(ctx: &Ctx, service: &Service, action: &str) -> Result<()> {
    let docker = ctx.docker_of(service)?;
    let list = containers(ctx, service, true).await?;
    if list.is_empty() {
        bail!("This service has not been deployed yet");
    }
    // Written first so the monitor does not fight the change.
    let desired = if action == "stop" {
        "stopped"
    } else {
        "running"
    };
    ctx.db.exec(
        "UPDATE services SET desired_state=?2 WHERE id=?1",
        [&service.id, desired],
    )?;
    let one = |c: Value| {
        let docker = docker.clone();
        async move {
            let id = c["Id"].as_str().unwrap_or_default().to_string();
            match action {
                "stop" => docker.stop(&id, 20).await,
                "restart" => docker.restart(&id).await,
                _ => docker.start(&id).await,
            }
        }
    };
    futures_util::future::try_join_all(list.into_iter().map(one)).await?;
    ctx.health.lock().unwrap().remove(&service.id);
    ctx.emit(
        "service",
        Some(&service.project_id),
        Some(&service.id),
        None,
    );
    proxy::sync(ctx, &service.server_id).await
}

async fn remove_containers(docker: &Docker, labels: &[String]) -> Result<()> {
    for c in docker.list(labels).await? {
        let id = c["Id"].as_str().unwrap_or_default();
        let _ = docker.stop(id, 10).await;
        docker.remove(id).await?;
    }
    Ok(())
}

/// Every image Hosty builds is tagged with the id of its deployment, also when that one failed.
async fn remove_images(ctx: &Ctx, docker: &Docker, deployments: &[&str]) -> Result<()> {
    let prefix = format!("{}/", ctx.cfg.namespace);
    for tag in docker
        .image_tags()
        .await?
        .iter()
        .filter(|t| t.starts_with(&prefix))
    {
        if deployments
            .iter()
            .any(|id| tag.rsplit(':').next() == Some(util::short(id)))
        {
            docker.remove_image(tag).await?;
        }
    }
    Ok(())
}

pub async fn delete_preview(ctx: &Ctx, id: &str) -> Result<()> {
    let Some(preview) = ctx.db.preview(id)? else {
        return Ok(());
    };
    let service = ctx
        .db
        .service(&preview.service_id)?
        .context("service not found")?;
    let docker = ctx.docker_of(&service)?;
    ctx.db.exec(
        "UPDATE previews SET active_deployment_id=NULL WHERE id=?1",
        [id],
    )?;
    proxy::sync(ctx, &service.server_id).await?;
    remove_containers(&docker, &[ctx.label(), format!("hosty.preview={id}")]).await?;
    let deployments: Vec<Deployment> = ctx
        .db
        .all("SELECT * FROM deployments WHERE preview_id=?1", [id])?;
    remove_images(
        ctx,
        &docker,
        &deployments
            .iter()
            .map(|d| d.id.as_str())
            .collect::<Vec<_>>(),
    )
    .await?;
    ctx.db.exec("DELETE FROM previews WHERE id=?1", [id])?;
    ctx.activity(
        "Hosty",
        "preview.removed",
        &format!(
            "Preview #{} of {} was removed",
            preview.number, service.name
        ),
        Some(&service.project_id),
        Some(&service.id),
    );
    Ok(())
}

/// Removes a service with its containers, images and volumes. Remote backups are left alone.
pub async fn delete_service(ctx: &Ctx, id: &str) -> Result<()> {
    let Some(service) = ctx.db.service(id)? else {
        return Ok(());
    };
    if let Err(e) = git::delete_webhook(ctx, &service).await {
        tracing::warn!("removing webhook: {e:#}");
    }
    let docker = ctx.docker_of(&service)?;
    proxy::sync(ctx, &service.server_id).await?;
    remove_containers(&docker, &[ctx.label(), format!("hosty.service={id}")]).await?;
    if service.kind == "compose" {
        let label = format!(
            "com.docker.compose.project={}",
            compose::project_name(&ctx.cfg.namespace, &service)
        );
        for n in docker.networks(&[label]).await? {
            docker
                .remove_network(n["Name"].as_str().unwrap_or_default())
                .await?;
        }
    }
    for v in docker
        .volumes(&[ctx.label(), format!("hosty.service={id}")])
        .await?
    {
        docker
            .remove_volume(v["Name"].as_str().unwrap_or_default())
            .await?;
    }
    let deployments: Vec<Deployment> = ctx
        .db
        .all("SELECT * FROM deployments WHERE service_id=?1", [id])?;
    remove_images(
        ctx,
        &docker,
        &deployments
            .iter()
            .map(|d| d.id.as_str())
            .collect::<Vec<_>>(),
    )
    .await?;
    let backups: PathBuf = ctx.cfg.path(&format!("backups/{}", util::short(id)));
    let _ = tokio::fs::remove_dir_all(backups).await;
    ctx.db.exec("DELETE FROM metrics WHERE subject=?1", [id])?;
    ctx.db.exec("DELETE FROM services WHERE id=?1", [id])?;
    ctx.health.lock().unwrap().remove(id);
    ctx.activity(
        "Hosty",
        "service.deleted",
        &format!("{} was deleted", service.name),
        Some(&service.project_id),
        None,
    );

    let left: i64 = ctx
        .db
        .scalar(
            "SELECT count(*) FROM services WHERE project_id=?1 AND server_id=?2",
            [&service.project_id, &service.server_id],
        )?
        .unwrap_or(0);
    if left == 0 {
        docker
            .remove_network(&ctx.network(&service.project_id))
            .await?;
    }
    // A project marked for deletion goes away together with its last service.
    ctx.db.exec(
        "DELETE FROM projects WHERE id=?1 AND id IN (SELECT value FROM settings WHERE key='deleting:'||?1)
           AND NOT EXISTS (SELECT 1 FROM services WHERE project_id=?1)",
        [&service.project_id],
    )?;
    ctx.db.exec("DELETE FROM settings WHERE key LIKE 'deleting:%' AND value NOT IN (SELECT id FROM projects)", [])?;
    ctx.emit("project", Some(&service.project_id), None, None);
    Ok(())
}
