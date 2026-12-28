//! Caddy, run as one container per server. The whole configuration is derived from the database and
//! applied atomically, so there is no incremental proxy state that could drift.
//!
//! Caddy drops a few connections whenever it reloads. Addresses of containers therefore live in small
//! files that Caddy reads per request: moving traffic to a new release replaces those files, and a
//! reload happens only when hosts, certificates or the number of replicas change.
use crate::{app::Ctx, docker::Docker, models::*, util};
use anyhow::{Context, Result};
use serde_json::{json, Value};
use std::time::Duration;

const IMAGE: &str = "caddy:2-alpine";

pub fn container(ctx: &Ctx) -> String {
    format!("{}-proxy", ctx.cfg.namespace)
}

/// Creates or starts the proxy and joins it to every project network it serves.
pub async fn ensure(ctx: &Ctx, server: &Server) -> Result<()> {
    let _guard = ctx.proxy_lock.lock().await;
    let docker = ctx.docker(server);
    let name = container(ctx);
    let (bind, http, https) = if server.is_local {
        (
            ctx.cfg.proxy_bind.clone(),
            ctx.cfg.http_port,
            ctx.cfg.https_port,
        )
    } else {
        ("0.0.0.0".into(), 80, 443)
    };
    let fingerprint = format!("1:{IMAGE}:{bind}:{http}:{https}");
    match docker.inspect(&name).await {
        Ok(c) if c["Config"]["Labels"]["hosty.fingerprint"] == fingerprint.as_str() => {
            if c["State"]["Running"] != true {
                docker.start(&name).await?;
            }
        }
        found => {
            if found.is_ok() {
                docker.remove(&name).await?;
            }
            if docker.image(IMAGE).await?.is_none() {
                docker
                    .pull(IMAGE, ctx.registry_auth(IMAGE)?, |_| {})
                    .await
                    .context("pulling the Caddy image")?;
            }
            let port = |p: u16| json!([{ "HostIp": bind, "HostPort": p.to_string() }]);
            let labels = json!({ "hosty.managed": ctx.cfg.namespace, "hosty.role": "proxy", "hosty.fingerprint": fingerprint });
            for volume in ["data", "config"] {
                docker
                    .ensure_volume(
                        &format!("{name}-{volume}"),
                        json!({ "hosty.managed": ctx.cfg.namespace }),
                    )
                    .await?;
            }
            let spec = json!({
                "Image": IMAGE,
                // --resume restores the last applied configuration after a reboot, even without Hosty.
                "Cmd": ["caddy", "run", "--resume"],
                "Labels": labels,
                "ExposedPorts": { "80/tcp": {}, "443/tcp": {}, "443/udp": {} },
                "HostConfig": {
                    "PortBindings": { "80/tcp": port(http), "443/tcp": port(https), "443/udp": port(https) },
                    "Binds": [format!("{name}-data:/data"), format!("{name}-config:/config")],
                    "RestartPolicy": { "Name": "unless-stopped" },
                    "ExtraHosts": ["host.docker.internal:host-gateway"],
                    "LogConfig": { "Type": "local", "Config": { "max-size": "10m", "max-file": "2" } },
                }
            });
            docker.create(&name, spec).await?;
            docker
                .start(&name)
                .await
                .context("starting the reverse proxy; are ports 80 and 443 free?")?;
        }
    }
    // The admin endpoint needs a moment after a cold start.
    for _ in 0..40 {
        if docker
            .exec_ok(&name, &["nc", "-z", "127.0.0.1", "2019"], None)
            .await
            .is_ok()
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    let projects: Vec<Project> = ctx.db.all(
        "SELECT * FROM projects WHERE id IN (SELECT project_id FROM services WHERE server_id=?1)",
        [&server.id],
    )?;
    for p in projects {
        let network = ctx.network(&p.id);
        docker
            .ensure_network(&network, json!({ "hosty.managed": ctx.cfg.namespace }))
            .await?;
        docker.connect(&network, &name).await?;
    }
    Ok(())
}

struct Route {
    host: String,
    tls: String,
    handler: Handler,
}
enum Handler {
    Upstreams(Vec<String>),
    Redirect(String),
}

/// Directory inside the proxy container that holds one file per upstream.
const UPSTREAMS: &str = "/config/upstreams";

fn upstream_file(host: &str, n: usize) -> String {
    format!("{UPSTREAMS}/{host}.{n}")
}

/// Brings one server's proxy in line with the database.
pub async fn sync(ctx: &Ctx, server_id: &str) -> Result<()> {
    let _guard = ctx.proxy_lock.lock().await;
    let Some(server) = ctx.db.server(server_id)? else {
        return Ok(());
    };
    let routes = routes(ctx, &server)?;
    let config = render(&routes, ctx.db.setting("acme_email").as_deref()).to_string();
    let docker = ctx.docker(&server);
    // Host names are validated and container names are generated, so neither needs quoting.
    let mut files = String::new();
    let mut keep = String::new();
    for r in &routes {
        if let Handler::Upstreams(list) = &r.handler {
            for (n, address) in list.iter().enumerate() {
                let path = upstream_file(&r.host, n);
                files += &format!("put {path} {address}\n");
                keep += &format!(" {path} ");
            }
        }
    }
    // Files are renamed into place, so a request sees either the old or the new address. Unused ones
    // go last, once the running configuration no longer mentions them.
    let script = format!(
        r#"set -e
mkdir -p {UPSTREAMS}
put() {{ printf %s "$2" > "$1.new"; mv "$1.new" "$1"; }}
{files}cat > /config/hosty.json.new
if ! cmp -s /config/hosty.json.new /config/hosty.json || [ ! -f /config/caddy/autosave.json ]; then
  caddy reload --config /config/hosty.json.new 2>&1
  mv /config/hosty.json.new /config/hosty.json
fi
for f in {UPSTREAMS}/*; do case '{keep}' in *" $f "*) ;; *) rm -f "$f" ;; esac; done"#
    );
    docker
        .exec_ok(
            &container(ctx),
            &["sh", "-c", &script],
            Some(config.as_bytes()),
        )
        .await
        .context("updating the reverse proxy")?;
    Ok(())
}

fn routes(ctx: &Ctx, server: &Server) -> Result<Vec<Route>> {
    let mut routes = Vec::new();
    if let Some(host) = ctx
        .db
        .setting("dashboard_domain")
        .filter(|h| !h.is_empty() && server.is_local)
    {
        let upstream = format!("host.docker.internal:{}", ctx.cfg.listen.port());
        routes.push(Route {
            host,
            tls: "auto".into(),
            handler: Handler::Upstreams(vec![upstream]),
        });
    }
    let services: Vec<Service> =
        ctx.db.all("SELECT * FROM services WHERE server_id=?1 AND active_deployment_id IS NOT NULL AND desired_state='running'", [&server.id])?;
    for service in services {
        let Some(active) = ctx
            .db
            .deployment(service.active_deployment_id.as_deref().unwrap_or_default())?
        else {
            continue;
        };
        for domain in ctx.db.domains(&service.id)? {
            let handler = match &domain.redirect_to {
                Some(target) => Handler::Redirect(target.clone()),
                None => Handler::Upstreams(upstreams(
                    &active,
                    domain.target_service.as_deref(),
                    domain.target_port,
                )),
            };
            routes.push(Route {
                host: domain.host,
                tls: domain.tls,
                handler,
            });
        }
        let previews: Vec<Preview> = ctx.db.all(
            "SELECT * FROM previews WHERE service_id=?1 AND active_deployment_id IS NOT NULL",
            [&service.id],
        )?;
        for preview in previews {
            let Some(d) = ctx
                .db
                .deployment(preview.active_deployment_id.as_deref().unwrap_or_default())?
            else {
                continue;
            };
            let Some(host) = preview.host else { continue };
            let tls = if preview
                .url
                .as_deref()
                .is_some_and(|u| u.starts_with("https:"))
            {
                "auto"
            } else {
                "off"
            };
            routes.push(Route {
                host,
                tls: tls.into(),
                handler: Handler::Upstreams(upstreams(&d, None, None)),
            });
        }
    }
    Ok(routes)
}

/// Compose containers are recorded as `service=container`, plain ones by name.
fn upstreams(d: &Deployment, target: Option<&str>, port: Option<u16>) -> Vec<String> {
    let port = port.or(d.port).unwrap_or(80);
    d.containers
        .iter()
        .filter_map(|c| match (c.split_once('='), target) {
            (Some((svc, name)), Some(t)) => (svc == t).then_some(name),
            (Some((_, name)), None) => Some(name),
            (None, _) => Some(c.as_str()),
        })
        .map(|name| format!("{name}:{port}"))
        .collect()
}

fn render(routes: &[Route], email: Option<&str>) -> Value {
    let mut secure = Vec::new();
    let mut plain = Vec::new();
    let mut internal = Vec::new();
    for r in routes {
        let handle = match &r.handler {
            Handler::Redirect(to) => json!([{
                "handler": "static_response", "status_code": 308,
                "headers": { "Location": [format!("{to}{{http.request.uri}}")] }
            }]),
            Handler::Upstreams(list) => json!([
                { "handler": "encode", "encodings": { "zstd": {}, "gzip": {} }, "prefer": ["zstd", "gzip"] },
                {
                    "handler": "reverse_proxy",
                    "upstreams": (0..list.len()).map(|n| json!({ "dial": format!("{{file.{}}}", upstream_file(&r.host, n)) })).collect::<Vec<_>>(),
                    // Retry briefly so a restarting replica is skipped instead of surfacing a 502.
                    "load_balancing": { "selection_policy": { "policy": "least_conn" }, "try_duration": "3s", "try_interval": "250ms" },
                    // Shorter than the retry window: the same entry may point to a healthy container by then.
                    "health_checks": { "passive": { "fail_duration": "2s" } },
                    "flush_interval": -1
                }
            ]),
        };
        let route = json!({ "match": [{ "host": [r.host] }], "handle": handle, "terminal": true });
        match r.tls.as_str() {
            "off" => plain.push(route),
            tls => {
                if tls == "internal" {
                    internal.push(r.host.clone());
                }
                secure.push(route);
            }
        }
    }
    let not_found = json!({ "handle": [{
        "handler": "static_response", "status_code": 404,
        "headers": { "Content-Type": ["text/plain; charset=utf-8"] },
        "body": "No deployment is available at this address.\n"
    }] });
    plain.push(not_found);
    let mut acme = json!({ "module": "acme" });
    if let Some(email) = email.filter(|e| !e.is_empty()) {
        acme["email"] = email.into();
    }
    let mut policies = Vec::new();
    if !internal.is_empty() {
        policies.push(json!({ "subjects": internal, "issuers": [{ "module": "internal" }] }));
    }
    policies.push(json!({ "issuers": [acme] }));
    let errors = json!({ "routes": [{ "handle": [{
        "handler": "static_response", "status_code": "{http.error.status_code}",
        "headers": { "Content-Type": ["text/plain; charset=utf-8"] },
        "body": "{http.error.status_code} {http.error.status_text}\nThe application is not responding.\n"
    }] }] });
    // Only failed requests reach the log, because of its level.
    json!({
        "admin": { "listen": "localhost:2019" },
        "logging": { "logs": { "default": { "level": "WARN" } } },
        "apps": {
            "http": {
                "grace_period": "10s",
                "servers": {
                    "https": { "listen": [":443"], "routes": secure, "errors": errors, "logs": {} },
                    "http": { "listen": [":80"], "routes": plain, "errors": errors, "logs": {} },
                }
            },
            "tls": { "automation": { "policies": policies } }
        }
    })
}

/// Probes a container from inside the proxy, i.e. over the exact path real traffic takes.
pub async fn probe(
    ctx: &Ctx,
    docker: &Docker,
    target: &str,
    port: u16,
    path: Option<&str>,
) -> Result<()> {
    let proxy = container(ctx);
    match path {
        Some(path) => {
            let url = format!("http://{target}:{port}/{}", path.trim_start_matches('/'));
            docker
                .exec_ok(
                    &proxy,
                    &["wget", "-q", "-T", "5", "-O", "/dev/null", &url],
                    None,
                )
                .await
        }
        None => {
            docker
                .exec_ok(
                    &proxy,
                    &["nc", "-z", "-w", "3", target, &port.to_string()],
                    None,
                )
                .await
        }
    }
    .map(drop)
}

/// Does the domain resolve to the server it is routed on?
pub async fn check_domain(ctx: &Ctx, domain: &Domain) -> Result<Value> {
    let service = ctx
        .db
        .service(&domain.service_id)?
        .context("service not found")?;
    let server = ctx.server_of(&service)?;
    let lookup = |host: String| async move {
        let found =
            tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, 443)))
                .await;
        let mut ips: Vec<String> = found
            .ok()
            .and_then(Result::ok)
            .into_iter()
            .flatten()
            .map(|a| a.ip().to_string())
            .collect();
        ips.sort();
        ips.dedup();
        ips
    };
    let (actual, expected) = tokio::join!(lookup(domain.host.clone()), lookup(server.host.clone()));
    let ok = actual.iter().any(|ip| expected.contains(ip));
    Ok(json!({ "ok": ok, "resolved": actual, "expected": server.host, "checked_at": util::now() }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_tls_modes_separately() {
        let up = || Handler::Upstreams(vec!["c:3000".into()]);
        let routes = [
            Route {
                host: "a.example.com".into(),
                tls: "auto".into(),
                handler: up(),
            },
            Route {
                host: "b.test.dev".into(),
                tls: "internal".into(),
                handler: up(),
            },
            Route {
                host: "c.1.2.3.4.sslip.io".into(),
                tls: "off".into(),
                handler: up(),
            },
            Route {
                host: "www.example.com".into(),
                tls: "auto".into(),
                handler: Handler::Redirect("https://example.com".into()),
            },
        ];
        let c = render(&routes, Some("ops@example.com"));
        let servers = &c["apps"]["http"]["servers"];
        assert_eq!(servers["https"]["routes"].as_array().unwrap().len(), 3);
        assert_eq!(
            servers["http"]["routes"].as_array().unwrap().len(),
            2,
            "plain host plus catch-all"
        );
        assert_eq!(
            c["apps"]["tls"]["automation"]["policies"][0]["subjects"][0],
            "b.test.dev"
        );
        assert_eq!(
            c["apps"]["tls"]["automation"]["policies"][1]["issuers"][0]["email"],
            "ops@example.com"
        );
    }

    #[test]
    fn upstream_selection() {
        let d = |containers: &[&str]| {
            Deployment {
            containers: containers.iter().map(|s| s.to_string()).collect(),
            port: Some(3000),
            ..serde_json::from_value(json!({"id":"d","service_id":"s","status":"ready","trigger":"manual","containers":"[]","created_at":0})).unwrap()
        }
        };
        assert_eq!(
            upstreams(&d(&["a-0", "a-1"]), None, None),
            ["a-0:3000", "a-1:3000"]
        );
        assert_eq!(
            upstreams(&d(&["web=p-web-1", "db=p-db-1"]), Some("web"), Some(80)),
            ["p-web-1:80"]
        );
    }
}
