//! Docker Compose applications. Compose itself normalises the file; Hosty then adds labels, the
//! project network and immutable image tags, and hands the result back to `docker compose up`.
use super::{build::passthrough, env::Env, Run};
use crate::{engines, models::*, util};
use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::{path::Path, time::Duration};
use tokio::io::AsyncWriteExt;

pub fn project_name(namespace: &str, service: &Service) -> String {
    format!("{namespace}-{}-{}", service.slug, util::short(&service.id))
}

/// Resolves variables and defaults into plain JSON.
pub async fn normalise(run: &Run<'_>, dir: &Path, file: &Path, env: &Env) -> Result<Value> {
    let mut cmd = run.ctx.docker_cli(&run.docker);
    cmd.envs(passthrough(env)).args([
        "compose",
        "-p",
        &project_name(&run.ctx.cfg.namespace, &run.service),
    ]);
    cmd.arg("--project-directory")
        .arg(dir)
        .arg("-f")
        .arg(file)
        .args(["config", "--format", "json"]);
    let out = cmd.output().await.context("running docker compose")?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        bail!("The Compose file is not valid: {}", stderr.trim());
    }
    if !stderr.trim().is_empty() {
        run.log.out(stderr.trim());
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// Service that receives web traffic: the first with a published or exposed port, skipping
/// well-known database ports.
pub fn main_service(config: &Value) -> Option<(String, u16)> {
    let services = config["services"].as_object()?;
    let is_db = |p: u16| engines::ENGINES.iter().any(|e| e.port == p);
    let port_of = |s: &Value| {
        let published = s["ports"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p["target"].as_u64());
        let exposed = s["expose"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| p.as_str()?.split('/').next()?.parse().ok());
        published
            .chain(exposed)
            .filter_map(|p| u16::try_from(p).ok())
            .find(|p| !is_db(*p))
    };
    services
        .iter()
        .find_map(|(name, s)| Some((name.clone(), port_of(s)?)))
}

pub fn transform(run: &Run<'_>, config: &mut Value, main: Option<&str>) -> Result<()> {
    let ns = &run.ctx.cfg.namespace;
    let network = run.ctx.network(&run.service.project_id);
    let service_count = config["services"].as_object().map_or(0, |s| s.len());
    let Some(services) = config["services"].as_object_mut().filter(|s| !s.is_empty()) else {
        bail!("The Compose file defines no services");
    };
    for (name, s) in services.iter_mut() {
        let Some(s) = s.as_object_mut() else { continue };
        s.remove("container_name"); // fixed names would collide between projects
        let labels = s.entry("labels").or_insert_with(|| json!({}));
        for (k, v) in run.labels() {
            labels[k] = v.into();
        }
        if s.contains_key("build") {
            s.insert(
                "image".into(),
                format!(
                    "{ns}/{}-{}:{}",
                    run.service.slug,
                    util::slugify(name),
                    util::short(&run.d.id)
                )
                .into(),
            );
            s.insert("pull_policy".into(), "never".into());
        }
        s.entry("logging").or_insert_with(
            || json!({ "driver": "local", "options": { "max-size": "10m", "max-file": "3" } }),
        );
        if !run.service.config.publish_ports {
            if let Some(ports) = s
                .remove("ports")
                .filter(|p| p.as_array().is_some_and(|p| !p.is_empty()))
            {
                let list: Vec<String> = ports
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| p["target"].to_string())
                    .collect();
                run.log.info(&format!(
                    "{name}: port {} stays private; traffic arrives through your domains",
                    list.join(", ")
                ));
            }
        }
        if s.contains_key("network_mode") {
            continue;
        }
        let networks = s
            .entry("networks")
            .or_insert_with(|| json!({ "default": null }));
        let mut aliases = vec![format!("{}-{name}", run.service.slug)];
        if main == Some(name) || service_count == 1 {
            aliases.push(run.service.slug.clone());
        }
        networks["hosty"] = json!({ "aliases": aliases });
    }
    config["networks"]["hosty"] = json!({ "name": network, "external": true });
    // Labelled volumes can be found again for backups and removal.
    for (_, v) in config["volumes"].as_object_mut().into_iter().flatten() {
        if v["external"] != true {
            if !v.is_object() {
                *v = json!({});
            }
            v["labels"]["hosty.managed"] = ns.as_str().into();
            v["labels"]["hosty.service"] = run.service.id.as_str().into();
        }
    }
    Ok(())
}

/// Whether the file mounts paths from the checkout, which must then outlive the deployment.
pub fn mounts_workspace(config: &Value, workspace: &Path) -> bool {
    let root = workspace.to_string_lossy();
    config["services"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(_, s)| {
            s["volumes"].as_array().into_iter().flatten().any(|v| {
                v["type"] == "bind" && v["source"].as_str().is_some_and(|p| p.starts_with(&*root))
            })
        })
}

/// Feeds the final configuration to Compose on stdin.
async fn compose(run: &Run<'_>, config: &Value, env: Option<&Env>, args: &[&str]) -> Result<bool> {
    let mut cmd = run.ctx.docker_cli(&run.docker);
    if let Some(env) = env {
        cmd.envs(passthrough(env));
    }
    cmd.args([
        "compose",
        "--ansi=never",
        "--progress=plain",
        "-p",
        &project_name(&run.ctx.cfg.namespace, &run.service),
        "-f",
        "-",
    ])
    .args(args);
    cmd.stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    let (out, err) = (
        child.stdout.take().expect("piped"),
        child.stderr.take().expect("piped"),
    );
    let text = config.to_string();
    let feed = async move {
        let _ = stdin.write_all(text.as_bytes()).await;
    };
    let (_, _, _, status) = tokio::join!(feed, run.log.pipe(out), run.log.pipe(err), child.wait());
    Ok(status?.success())
}

pub async fn build(run: &Run<'_>, config: &Value, env: &Env) -> Result<()> {
    if config["services"]
        .as_object()
        .into_iter()
        .flatten()
        .any(|(_, s)| !s["build"].is_null())
    {
        run.log.step("Building images");
        if !compose(run, config, Some(env), &["build"]).await? {
            bail!("The build failed. The log shows the failing step.");
        }
    }
    Ok(())
}

/// Starts the application and returns its containers as `service=container`.
pub async fn up(run: &Run<'_>, config: &Value) -> Result<Vec<String>> {
    run.log.step("Starting services");
    // Builds already happened; dropping the section lets rollbacks work without the source.
    let mut config = config.clone();
    for (_, s) in config["services"].as_object_mut().into_iter().flatten() {
        s.as_object_mut().map(|s| s.remove("build"));
    }
    for (key, n) in config["networks"].as_object_mut().into_iter().flatten() {
        let plain = n["external"] != true
            && n["ipam"]["config"].is_null()
            && (n["driver"].is_null() || n["driver"] == "bridge");
        let Some(name) = n["name"].as_str().filter(|_| plain && key != "hosty") else {
            continue;
        };
        if let Some(subnet) = run.docker.subnet_for(name).await? {
            n["ipam"]["config"] = json!([{ "subnet": subnet }]);
        }
    }
    // Registries drop connections now and then; pulling again resumes from the finished layers.
    for attempt in 1..=3 {
        if compose(
            run,
            &config,
            None,
            &[
                "pull",
                "--quiet",
                "--policy",
                "missing",
                "--ignore-buildable",
            ],
        )
        .await?
            || attempt == 3
        {
            break;
        }
        run.log.info("Pulling images failed, trying again");
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
    if !compose(
        run,
        &config,
        None,
        &["up", "-d", "--remove-orphans", "--quiet-pull"],
    )
    .await?
    {
        bail!("Compose could not start the application. The log has the reason.");
    }
    run.log.step("Waiting for services to become healthy");
    let label = format!(
        "com.docker.compose.project={}",
        project_name(&run.ctx.cfg.namespace, &run.service)
    );
    let deadline = tokio::time::Instant::now()
        + Duration::from_secs(u64::from(run.service.config.health_timeout.max(120)));
    let mut stable = 0;
    loop {
        let containers = run.docker.list(std::slice::from_ref(&label)).await?;
        let mut waiting = Vec::new();
        let mut running = Vec::new();
        for c in &containers {
            let name = c["Names"][0]
                .as_str()
                .unwrap_or_default()
                .trim_start_matches('/')
                .to_string();
            let service = c["Labels"]["com.docker.compose.service"]
                .as_str()
                .unwrap_or_default()
                .to_string();
            let info = run.docker.inspect(&name).await?;
            let state = &info["State"];
            let restarts = info["RestartCount"].as_i64().unwrap_or(0);
            match (
                state["Status"].as_str().unwrap_or_default(),
                state["Health"]["Status"].as_str(),
            ) {
                ("running", None | Some("healthy") | Some("none")) => {
                    running.push(format!("{service}={name}"))
                }
                ("exited", _) if state["ExitCode"] == 0 => {} // one-shot task
                (status, _)
                    if (status == "exited"
                        && info["HostConfig"]["RestartPolicy"]["Name"] == "no")
                        || restarts > 3 =>
                {
                    run.tail_container(&name).await;
                    bail!("{service} stopped with exit code {}", state["ExitCode"]);
                }
                _ => waiting.push(service),
            }
        }
        // Two clean passes in a row, so a container that dies right after starting is noticed.
        stable = if waiting.is_empty() && !running.is_empty() {
            stable + 1
        } else {
            0
        };
        if stable >= 2 {
            return Ok(running);
        }
        if tokio::time::Instant::now() > deadline {
            for c in &containers {
                if c["State"] != "running"
                    || c["Status"]
                        .as_str()
                        .is_some_and(|s| s.contains("unhealthy"))
                {
                    run.tail_container(c["Id"].as_str().unwrap_or_default())
                        .await;
                }
            }
            bail!(
                "These services did not become healthy in time: {}",
                waiting.join(", ")
            );
        }
        tokio::time::sleep(Duration::from_secs(2)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_web_service() {
        let c = json!({ "services": {
            "db": { "ports": [{ "target": 5432 }] },
            "web": { "ports": [{ "target": 8080, "published": "80" }] },
        } });
        assert_eq!(main_service(&c), Some(("web".into(), 8080)));
        assert_eq!(
            main_service(&json!({ "services": { "a": { "expose": ["3000/tcp"] } } })),
            Some(("a".into(), 3000))
        );
        assert_eq!(main_service(&json!({ "services": { "worker": {} } })), None);
    }
}
