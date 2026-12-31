//! Turns a source directory into an image, using BuildKit through `docker buildx`.
use super::{env::Env, log::DeployLog};
use crate::{app::Ctx, crypto, docker::Docker, models::*};
use anyhow::{anyhow, bail, Context, Result};
use std::path::{Component, Path, PathBuf};

const RAILPACK: &str = "0.46.2";
const RAILPACK_SHA256: [(&str, &str); 2] = [
    (
        "x86_64",
        "95342c705a29a0bed31108d03726dbdfb9d4e128464926e13430ce2cf3ebca6c",
    ),
    (
        "arm64",
        "0b78b33ae8c3331a8442a0956959dea3b5febda0de1525d8c088c7544c779984",
    ),
];

/// Joins a user-supplied path, refusing to leave `base` even through symlinks.
pub fn inside(base: &Path, sub: &str) -> Result<PathBuf> {
    let sub = Path::new(sub.trim_start_matches('/'));
    if sub
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        bail!("“{}” must be a path inside the repository", sub.display());
    }
    let path = base
        .join(sub)
        .canonicalize()
        .with_context(|| format!("“{}” does not exist in the repository", sub.display()))?;
    if !path.starts_with(base.canonicalize()?) {
        bail!("“{}” points outside the repository", sub.display());
    }
    Ok(path)
}

/// Downloads the pinned Railpack release on first use and verifies its checksum.
async fn railpack(ctx: &Ctx, log: &DeployLog) -> Result<PathBuf> {
    let bin = ctx.cfg.path(&format!("bin/railpack-{RAILPACK}"));
    if bin.exists() {
        return Ok(bin);
    }
    let arch = if cfg!(target_arch = "aarch64") {
        "arm64"
    } else {
        "x86_64"
    };
    log.info(&format!("Downloading Railpack {RAILPACK}"));
    let url = format!("https://github.com/railwayapp/railpack/releases/download/v{RAILPACK}/railpack-v{RAILPACK}-{arch}-unknown-linux-musl.tar.gz");
    let data = ctx
        .http
        .get(url)
        .send()
        .await?
        .error_for_status()?
        .bytes()
        .await
        .context("downloading Railpack")?;
    let expected = RAILPACK_SHA256
        .iter()
        .find(|(a, _)| *a == arch)
        .map(|(_, s)| *s)
        .unwrap_or_default();
    if crypto::sha256_hex(&data) != expected {
        bail!("the downloaded Railpack release failed its checksum");
    }
    let dir = ctx.cfg.path(&format!("bin/tmp-{}", crate::util::random(8)));
    tokio::fs::create_dir_all(&dir).await?;
    let archive = dir.join("railpack.tar.gz");
    tokio::fs::write(&archive, &data).await?;
    let out = tokio::process::Command::new("tar")
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&dir)
        .arg("railpack")
        .output()
        .await?;
    if !out.status.success() {
        bail!(
            "could not unpack Railpack: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    tokio::fs::rename(dir.join("railpack"), &bin).await?;
    let _ = tokio::fs::remove_dir_all(dir).await;
    Ok(bin)
}

/// Held for reading while a build uses a builder of ours, so that it is never stopped under one.
static BUILDER: tokio::sync::RwLock<()> = tokio::sync::RwLock::const_new(());

fn builder(ctx: &Ctx, docker: &Docker) -> String {
    let server = crypto::sha256_hex(docker.host());
    format!("{}-{}", ctx.cfg.namespace, &server[..8])
}

/// Railpack needs BuildKit's merge operation. The one inside Docker only has it with the containerd
/// image store, which Docker installations that were upgraded from before version 29 lack.
/// Those get a BuildKit container of their own.
async fn own_builder(ctx: &Ctx, docker: &Docker, log: &DeployLog) -> Result<Option<String>> {
    let info = docker.info().await?;
    if info["DriverStatus"].to_string().contains("containerd") {
        return Ok(None);
    }
    static CREATING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _one_at_a_time = CREATING.lock().await;
    let name = builder(ctx, docker);
    let known = ctx
        .docker_cli(docker)
        .args(["buildx", "inspect", &name])
        .output()
        .await?;
    if !known.status.success() {
        log.info(
            "Docker keeps images in its older format here, so Hosty starts a separate BuildKit",
        );
        let mut cmd = ctx.docker_cli(docker);
        cmd.args([
            "buildx",
            "create",
            "--driver=docker-container",
            "--name",
            &name,
        ]);
        if !log.command(cmd).await? {
            bail!("The builder could not be created. The log has the reason.");
        }
    }
    Ok(Some(name))
}

/// Ends our own BuildKit unless a build uses it. Its cache stays, or goes too when `remove` is set.
pub async fn release_builder(ctx: &Ctx, docker: &Docker, remove: bool) {
    let Ok(_alone) = BUILDER.try_write() else {
        return;
    };
    let action = if remove { "rm" } else { "stop" };
    let _ = ctx
        .docker_cli(docker)
        .args(["buildx", action, &builder(ctx, docker)])
        .output()
        .await;
}

/// Fails when fetched source contains a link to Hosty's own files, which build tools would follow.
/// Other links out of the source are normal, such as a virtual environment's link to Python.
pub async fn refuse_links(source: &Path, data_dir: &Path) -> Result<()> {
    let (source, data) = (source.canonicalize()?, data_dir.canonicalize()?);
    tokio::task::spawn_blocking(move || {
        let mut dirs = vec![source.clone()];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir)? {
                let entry = entry?;
                let kind = entry.file_type()?;
                if kind.is_dir() {
                    dirs.push(entry.path());
                } else if kind.is_symlink() {
                    // A link to nothing cannot be read through.
                    let Ok(target) = entry.path().canonicalize() else {
                        continue;
                    };
                    let private = target.starts_with(&data)
                        || data.starts_with(&target)
                        || target.starts_with("/proc");
                    if private && !target.starts_with(&source) {
                        let name = entry.path();
                        let name = name.strip_prefix(&source).unwrap_or(&name);
                        bail!(
                            "“{}” is a link to a place on the server that builds may not read",
                            name.display()
                        );
                    }
                }
            }
        }
        Ok(())
    })
    .await?
}

/// Writes a file into fetched source, replacing a link of that name instead of following it.
pub async fn write_new(path: &Path, text: &str) -> Result<()> {
    use tokio::io::AsyncWriteExt;
    match tokio::fs::remove_file(path).await {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .await?;
    file.write_all(text.as_bytes()).await?;
    file.flush().await?;
    Ok(())
}

/// Clears what our own BuildKit has not used for `age`. Does nothing where there is none.
pub async fn prune_builder(ctx: &Ctx, docker: &Docker, age: &str) {
    let name = builder(ctx, docker);
    let run = |args: &[&str]| {
        let mut cmd = ctx.docker_cli(docker);
        cmd.args(args).kill_on_drop(true);
        async move { cmd.output().await.is_ok_and(|o| o.status.success()) }
    };
    // A build holds this for reading, so the builder is not stopped under one that starts now.
    let held = BUILDER.read().await;
    // Starts it too: between builds it is stopped, and a stopped builder cannot be pruned.
    if !run(&["buildx", "inspect", "--bootstrap", &name]).await {
        return;
    }
    let until = format!("until={age}");
    let prune = [
        "buildx",
        "prune",
        "--builder",
        &name,
        "--all",
        "--force",
        "--filter",
        &until,
    ];
    if !run(&prune).await {
        tracing::warn!("could not clear the cache of the builder {name}");
    }
    drop(held);
    release_builder(ctx, docker, false).await;
}

/// Application variables that may be handed to build tools running on the control plane. Names that
/// would redirect or hijack those tools themselves are left out.
pub fn passthrough(env: &Env) -> impl Iterator<Item = (&String, &String)> {
    env.iter().filter(|(k, _)| {
        !["PATH", "HOME", "SHELL", "IFS"].contains(&k.as_str())
            && !["DOCKER_", "LD_", "BUILDX_", "COMPOSE_", "MISE_", "GIT_"]
                .iter()
                .any(|p| k.starts_with(p))
    })
}

pub struct Build<'a> {
    pub ctx: &'a Ctx,
    pub docker: &'a Docker,
    pub log: &'a DeployLog,
    pub service: &'a Service,
    pub env: &'a Env,
    pub tag: &'a str,
}

impl Build<'_> {
    pub async fn run(&self, workspace: &Path, root: &str) -> Result<()> {
        let dir = inside(workspace, root)?;
        let config = &self.service.config;
        let name = config
            .dockerfile
            .as_deref()
            .filter(|d| !d.is_empty())
            .unwrap_or("Dockerfile");
        let dockerfile = match config.builder {
            Builder::Railpack => None,
            Builder::Dockerfile => Some(inside(&dir, name)?),
            Builder::Auto => inside(&dir, name).ok(),
        };
        match dockerfile {
            Some(file) => self.dockerfile(&dir, &file).await,
            None => {
                // Beside the checkout, not in it: a repository could have put a link in its place.
                let plan = workspace.with_extension("plan.json");
                let result = self.railpack(&plan, &dir).await;
                let _ = tokio::fs::remove_file(&plan).await;
                result
            }
        }
    }

    fn buildx(&self) -> tokio::process::Command {
        let mut cmd = self.ctx.docker_cli(self.docker);
        // Secrets reach BuildKit by variable name, so values stay out of the process list.
        cmd.envs(passthrough(self.env));
        cmd.args([
            "buildx",
            "build",
            "--progress=plain",
            "--load",
            "--provenance=false",
            "-t",
            self.tag,
        ]);
        cmd.args([
            "--label",
            &format!("hosty.managed={}", self.ctx.cfg.namespace),
        ]);
        cmd.args(["--label", &format!("hosty.service={}", self.service.id)]);
        cmd
    }

    async fn dockerfile(&self, dir: &Path, file: &Path) -> Result<()> {
        self.log.step("Building with Dockerfile");
        let text = tokio::fs::read_to_string(file).await?;
        let mut cmd = self.buildx();
        for (key, _) in passthrough(self.env).filter(|(k, _)| declares_arg(&text, k)) {
            cmd.args(["--build-arg", key]);
        }
        cmd.arg("-f").arg(file).arg(dir);
        self.finish(cmd).await
    }

    async fn railpack(&self, plan: &Path, dir: &Path) -> Result<()> {
        self.log.step("Building with Railpack");
        let bin = railpack(self.ctx, self.log).await?;
        let mut cmd = tokio::process::Command::new(bin);
        cmd.arg("prepare")
            .arg(dir)
            .arg("--plan-out")
            .arg(plan)
            .envs(passthrough(self.env))
            .env("NO_COLOR", "1");
        for (key, _) in passthrough(self.env) {
            cmd.args(["--env", key]);
        }
        let config = &self.service.config;
        for (flag, value) in [
            ("--build-cmd", &config.build_command),
            ("--start-cmd", &config.start_command),
        ] {
            if let Some(v) = value.as_deref().filter(|v| !v.is_empty()) {
                cmd.args([flag, v]);
            }
        }
        if !self.log.command(cmd).await? {
            bail!("Railpack could not work out how to build this application. Add a Dockerfile, or set the build and start commands.");
        }
        let mut cmd = self.buildx();
        cmd.args(["--label", "hosty.builder=railpack"]);
        cmd.arg("--build-arg").arg(format!(
            "BUILDKIT_SYNTAX=ghcr.io/railwayapp/railpack-frontend:v{RAILPACK}"
        ));
        cmd.arg("--build-arg")
            .arg(format!("cache-key={}", self.service.id));
        let joined: String = self.env.iter().map(|(k, v)| format!("{k}={v}\0")).collect();
        cmd.arg("--build-arg")
            .arg(format!("secrets-hash={}", crypto::sha256_hex(joined)));
        for (key, _) in passthrough(self.env) {
            cmd.args(["--secret", &format!("id={key},env={key}")]);
        }
        let using = BUILDER.read().await;
        let own = own_builder(self.ctx, self.docker, self.log).await?;
        if let Some(name) = &own {
            cmd.args(["--builder", name]);
        }
        cmd.arg("-f").arg(plan).arg(dir);
        let result = self.finish(cmd).await;
        drop(using);
        if own.is_some() {
            release_builder(self.ctx, self.docker, false).await; // idle, it would keep its memory
        }
        result
    }

    async fn finish(&self, cmd: tokio::process::Command) -> Result<()> {
        if !self.log.command(cmd).await? {
            bail!("The build failed. The log shows the failing step.");
        }
        self.docker
            .image(self.tag)
            .await?
            .map(drop)
            .ok_or_else(|| anyhow!("the build finished without producing an image"))
    }
}

fn declares_arg(dockerfile: &str, key: &str) -> bool {
    dockerfile.lines().any(|l| {
        let mut words = l.split_whitespace();
        words.next().is_some_and(|w| w.eq_ignore_ascii_case("ARG"))
            && words.any(|w| w.split('=').next() == Some(key))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_stay_inside() {
        let base = std::env::temp_dir().join(format!("hosty-inside-{}", crate::util::random(8)));
        std::fs::create_dir_all(base.join("apps/web")).unwrap();
        std::os::unix::fs::symlink("/etc", base.join("evil")).unwrap();
        assert!(
            inside(&base, "").is_ok()
                && inside(&base, "/apps/web").is_ok()
                && inside(&base, "./apps").is_ok()
        );
        assert!(
            inside(&base, "../x").is_err()
                && inside(&base, "evil").is_err()
                && inside(&base, "nope").is_err()
        );
    }

    #[tokio::test]
    async fn source_cannot_reach_hosty_through_links() {
        use std::os::unix::fs::symlink;
        let data = std::env::temp_dir().join(format!("hosty-links-{}", crate::util::random(8)));
        let source = data.join("builds/one");
        std::fs::create_dir_all(source.join("web")).unwrap();
        std::fs::write(data.join("master.key"), "key").unwrap();
        std::fs::write(source.join("web/real"), "").unwrap();
        symlink("real", source.join("web/inside")).unwrap();
        symlink("/nowhere/at/all", source.join("web/dangling")).unwrap();
        symlink("/bin/sh", source.join("web/python")).unwrap();
        refuse_links(&source, &data).await.unwrap();
        for target in ["../../../master.key", "/", "/proc/self/environ", "../../.."] {
            let link = source.join("web/.nvmrc");
            symlink(target, &link).unwrap();
            assert!(refuse_links(&source, &data).await.is_err(), "{target}");
            std::fs::remove_file(link).unwrap();
        }

        let compose = source.join("compose.yaml");
        symlink(data.join("master.key"), &compose).unwrap();
        write_new(&compose, "services: {}").await.unwrap();
        write_new(&compose, "services: {a: {}}").await.unwrap();
        let read = |p| std::fs::read_to_string(p).unwrap();
        assert_eq!(read(data.join("master.key")), "key");
        assert_eq!(read(compose), "services: {a: {}}");
        std::fs::remove_dir_all(data).unwrap();
    }

    #[test]
    fn build_args_only_when_declared() {
        let f = "FROM x\nARG API_URL\narg TOKEN=default OTHER\n# ARG NOPE\n";
        assert!(
            declares_arg(f, "API_URL")
                && declares_arg(f, "TOKEN")
                && declares_arg(f, "OTHER")
                && !declares_arg(f, "NOPE")
        );
    }
}
