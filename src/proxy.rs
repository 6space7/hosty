//! Caddy, run as one container per server.
//!
//! Caddy loses requests whenever it reloads: the old listener closes every connection whose
//! request it has not read yet. So its configuration never changes while Hosty runs. It holds no
//! host names at all. What a host leads to is written as empty files into one directory per host,
//! and the configuration looks them up on every request:
//!
//! ```text
//! /config/routes/h/app.example.com/u0=web-1:3000    first container
//!                                  u1=web-2:3000    second container
//!                                  tls              serve it over HTTPS
//!                                  acme             it may get a public certificate
//! /config/routes/h/www.example.com/to=https:app.example.com
//! ```
//!
//! Certificates are issued on the first visit, after Caddy has asked itself whether the host has
//! an `acme` file. Only a new set of hosts with self-signed certificates, or a new ACME email,
//! still reloads Caddy.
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

/// Directory inside the proxy container that holds one directory per host.
const ROUTES: &str = "/config/routes/h";
/// Where Caddy asks whether it may get a certificate for a host.
const ASK: &str = "localhost:2018";
/// As many as a service may have replicas.
const MAX_UPSTREAMS: usize = 20;

/// The files that describe the routes, one per line and relative to `ROUTES`.
fn files(routes: &[Route]) -> String {
    let mut files = String::new();
    for r in routes {
        // Host names are validated and container names are generated, so neither needs quoting.
        let host = r.host.to_lowercase();
        match &r.handler {
            Handler::Upstreams(list) => {
                for (n, address) in list.iter().take(MAX_UPSTREAMS).enumerate() {
                    files += &format!("{host}/u{n}={address}\n");
                }
            }
            Handler::Redirect(to) => {
                let (scheme, rest) = to.split_once("://").unwrap_or(("https", to));
                files += &format!("{host}/to={scheme}:{rest}\n");
            }
        }
        if r.tls != "off" {
            files += &format!("{host}/tls\n");
        }
        // Only these may get a certificate on demand; the built-in authority has its own list.
        if r.tls == "auto" {
            files += &format!("{host}/acme\n");
        }
    }
    files
}

/// Brings one server's proxy in line with the database.
pub async fn sync(ctx: &Ctx, server_id: &str) -> Result<()> {
    let _guard = ctx.proxy_lock.lock().await;
    let Some(server) = ctx.db.server(server_id)? else {
        return Ok(());
    };
    let routes = routes(ctx, &server)?;
    let mut internal: Vec<String> = routes
        .iter()
        .filter(|r| r.tls == "internal")
        .map(|r| r.host.to_lowercase())
        .collect();
    internal.sort();
    let config = render(&internal, ctx.db.setting("acme_email").as_deref());
    let docker = ctx.docker(&server);
    // New files appear before stale ones go, so a host that stays always leads somewhere.
    // Caddy keeps reading the files of an earlier version until it has the new configuration.
    let script = format!(
        r#"set -e
mkdir -p {ROUTES}
cd {ROUTES}
keep='
'
while IFS= read -r f && [ "$f" != . ]; do
  mkdir -p "{ROUTES}/${{f%%/*}}"
  [ "${{f##*/}}" != acme ] || [ -e "{ROUTES}/$f" ] || echo "new ${{f%%/*}}"
  : > "{ROUTES}/$f"
  keep="$keep$f
"
done
for f in */*; do
  case "$keep" in *"
$f
"*) ;; *) rm -f "{ROUTES}/$f" ;; esac
done
find {ROUTES} -mindepth 1 -maxdepth 1 -type d -empty -delete
cat > /config/hosty.json.new
if ! cmp -s /config/hosty.json.new /config/hosty.json || [ ! -f /config/caddy/autosave.json ]; then
  caddy reload --config /config/hosty.json.new >&2
  mv /config/hosty.json.new /config/hosty.json
fi
rm -rf /config/upstreams"#
    );
    // Written out here because it nests deeper than serde_json reads back.
    let input = format!("{}.\n{config}", files(&routes));
    let out = docker
        .exec_ok(
            &container(ctx),
            &["sh", "-c", &script],
            Some(input.as_bytes()),
        )
        .await
        .context("updating the reverse proxy")?;
    let fresh: Vec<String> = out
        .lines()
        .filter_map(|l| l.strip_prefix("new "))
        .map(String::from)
        .collect();
    if !fresh.is_empty() {
        tokio::spawn(first_visit(ctx.clone(), server, fresh));
    }
    Ok(())
}

/// Caddy gets a certificate when a host is first visited. Visiting right away spares the first
/// person the wait.
async fn first_visit(ctx: Ctx, server: Server, hosts: Vec<String>) {
    let target = if server.is_local {
        let bind = match ctx.cfg.proxy_bind.as_str() {
            "0.0.0.0" | "" => "127.0.0.1",
            bind => bind,
        };
        format!("{bind}:{}", ctx.cfg.https_port)
    } else {
        format!("{}:443", server.host)
    };
    let Some(address) = tokio::net::lookup_host(&target)
        .await
        .ok()
        .and_then(|mut a| a.next())
    else {
        return;
    };
    for host in hosts {
        // The certificate may be missing or self-signed at this point, and neither matters here.
        let client = reqwest::Client::builder()
            .resolve(&host, address)
            .danger_accept_invalid_certs(true)
            .timeout(Duration::from_secs(90))
            .build();
        if let Ok(client) = client {
            let _ = client
                .get(format!("https://{host}:{}/", address.port()))
                .send()
                .await;
        }
    }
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

/// The whole configuration. It names no host, so it stays the same while routes come and go.
fn render(internal: &[String], email: Option<&str>) -> Value {
    let host_files = |pattern: &str| json!({ "file": { "root": format!("{ROUTES}/{{http.request.host}}"), "try_files": [pattern] } });
    // Keeps what a file's name says, under `{http.regexp.<name>.1}`, and goes on with `then`.
    let capture = |name: &str, pattern: &str, then: Value| {
        json!([{ "handler": "subroute", "routes": [{
            "match": [{ "vars_regexp": { "{http.matchers.file.relative}": { "name": name, "pattern": pattern } } }],
            "handle": then
        }] }])
    };
    let redirect = |to: &str| json!([{ "handler": "static_response", "status_code": 308, "headers": { "Location": [to] } }]);
    // Built from the inside out: the routes that apply once `n` upstreams are known. Either there
    // is one more, or these are all and the request goes to them.
    let mut known = Value::Null;
    for n in (1..=MAX_UPSTREAMS).rev() {
        let proxy = json!({ "handle": [
            { "handler": "encode", "encodings": { "zstd": {}, "gzip": {} }, "prefer": ["zstd", "gzip"] },
            {
                "handler": "reverse_proxy",
                "upstreams": (0..n).map(|i| json!({ "dial": format!("{{http.regexp.u{i}.1}}") })).collect::<Vec<_>>(),
                // Retry briefly so a restarting replica is skipped instead of surfacing a 502.
                "load_balancing": { "selection_policy": { "policy": "round_robin" }, "try_duration": "3s", "try_interval": "100ms" },
                "flush_interval": -1
            }
        ] });
        known = if known.is_null() {
            json!([proxy])
        } else {
            let more = capture(
                &format!("u{n}"),
                &format!("^/u{n}=(.+)$"),
                json!([{ "handler": "subroute", "routes": known }]),
            );
            json!([{ "match": [host_files(&format!("/u{n}=*"))], "handle": more }, proxy])
        };
    }
    let lookup = |secure: bool| {
        let mut found = known.as_array().cloned().unwrap_or_default();
        if !secure {
            let to_https = redirect("https://{http.request.host}{http.request.uri}");
            found.insert(
                0,
                json!({ "match": [host_files("/tls")], "handle": to_https }),
            );
        }
        let by_host = json!([
            {
                "match": [host_files("/u0=*")],
                "handle": capture("u0", "^/u0=(.+)$", json!([{ "handler": "subroute", "routes": found }]))
            },
            {
                "match": [host_files("/to=*")],
                "handle": capture(
                    "to",
                    "^/to=(https?):(.+)$",
                    redirect("{http.regexp.to.1}://{http.regexp.to.2}{http.request.uri}")
                )
            },
        ]);
        // Directories are in lower case, and Caddy can only lower a name in a template.
        let lower = r#"{{ .RespHeader.Set "Location" (printf "%s://%s%s" (placeholder "http.request.scheme") (lower .Req.Host) .Req.URL.RequestURI) }}"#;
        json!([
            {
                // Anything else in a host name could be read as a pattern or a path.
                "match": [{ "vars_regexp": { "{http.request.host}": { "pattern": "^[a-z0-9.-]+$" } } }],
                "handle": [{ "handler": "subroute", "routes": by_host }]
            },
            {
                "match": [{ "header_regexp": { "Host": { "pattern": "[A-Z]" } } }],
                "handle": [
                    { "handler": "templates", "mime_types": ["text/plain"] },
                    { "handler": "static_response", "status_code": 308, "headers": { "Content-Type": ["text/plain"] }, "body": lower }
                ]
            },
            { "handle": [{
                "handler": "static_response", "status_code": 404,
                "headers": { "Content-Type": ["text/plain; charset=utf-8"] },
                "body": "No deployment is available at this address.\n"
            }] }
        ])
    };
    let errors = json!({ "routes": [{ "handle": [{
        "handler": "static_response", "status_code": "{http.error.status_code}",
        "headers": { "Content-Type": ["text/plain; charset=utf-8"] },
        "body": "{http.error.status_code} {http.error.status_text}\nThe application is not responding.\n"
    }] }] });
    let ask = json!([
        {
            "match": [{
                "vars_regexp": { "{http.request.uri.query.domain}": { "pattern": "^[a-z0-9.-]+$" } },
                "file": { "root": ROUTES, "try_files": ["/{http.request.uri.query.domain}/acme"] }
            }],
            "handle": [{ "handler": "static_response", "status_code": 200 }]
        },
        { "handle": [{ "handler": "static_response", "status_code": 404 }] }
    ]);
    let mut acme = json!({ "module": "acme" });
    if let Some(email) = email.filter(|e| !e.is_empty()) {
        acme["email"] = email.into();
    }
    let mut policies = Vec::new();
    let mut tls = json!({});
    if !internal.is_empty() {
        policies.push(json!({ "subjects": internal, "issuers": [{ "module": "internal" }] }));
        tls["certificates"] = json!({ "automate": internal });
    }
    policies.push(json!({ "on_demand": true, "issuers": [acme] }));
    tls["automation"] = json!({
        "on_demand": { "permission": { "module": "http", "endpoint": format!("http://{ASK}/") } },
        "policies": policies
    });
    // Certificates and redirects are decided per request above, so Caddy must not add its own.
    let auto = json!({ "disable_redirects": true });
    json!({
        "admin": { "listen": "localhost:2019" },
        // Requests that failed, and why. Everything else only from warnings up.
        "logging": { "logs": {
            "default": { "level": "WARN", "exclude": ["http.log.error"] },
            "errors": { "level": "DEBUG", "include": ["http.log.error"] }
        } },
        "apps": {
            "http": {
                "grace_period": "10s",
                "servers": {
                    "https": { "listen": [":443"], "routes": lookup(true), "errors": errors, "logs": {}, "tls_connection_policies": [{}], "automatic_https": auto },
                    "http": { "listen": [":80"], "routes": lookup(false), "errors": errors, "logs": {}, "automatic_https": auto },
                    "ask": { "listen": [ASK], "routes": ask, "automatic_https": auto },
                }
            },
            "tls": tls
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
    let cloudflare = !ok && !actual.is_empty() && actual.iter().all(|ip| is_cloudflare(ip));
    Ok(
        json!({ "ok": ok, "cloudflare": cloudflare, "resolved": actual, "expected": server.host, "checked_at": util::now() }),
    )
}

/// Whether an address belongs to Cloudflare's proxy, which hides where a record really points.
/// The ranges are those of https://www.cloudflare.com/ips/.
fn is_cloudflare(ip: &str) -> bool {
    const V4: [([u8; 4], u32); 15] = [
        ([173, 245, 48, 0], 20),
        ([103, 21, 244, 0], 22),
        ([103, 22, 200, 0], 22),
        ([103, 31, 4, 0], 22),
        ([141, 101, 64, 0], 18),
        ([108, 162, 192, 0], 18),
        ([190, 93, 240, 0], 20),
        ([188, 114, 96, 0], 20),
        ([197, 234, 240, 0], 22),
        ([198, 41, 128, 0], 17),
        ([162, 158, 0, 0], 15),
        ([104, 16, 0, 0], 13),
        ([104, 24, 0, 0], 14),
        ([172, 64, 0, 0], 13),
        ([131, 0, 72, 0], 22),
    ];
    const V6: [(u32, u32); 7] = [
        (0x2400_cb00, 32),
        (0x2606_4700, 32),
        (0x2803_f800, 32),
        (0x2405_b500, 32),
        (0x2405_8100, 32),
        (0x2a06_98c0, 29),
        (0x2c0f_f248, 32),
    ];
    let within = |start: u32, net: u32, bits: u32| (start ^ net) >> (32 - bits) == 0;
    match ip.parse() {
        Ok(std::net::IpAddr::V4(a)) => V4
            .iter()
            .any(|(net, bits)| within(a.into(), u32::from_be_bytes(*net), *bits)),
        Ok(std::net::IpAddr::V6(a)) => {
            let start = (u128::from(a) >> 96) as u32;
            V6.iter().any(|(net, bits)| within(start, *net, *bits))
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloudflare_addresses() {
        for ip in [
            "104.21.52.164",
            "172.67.201.84",
            "2606:4700:3032::ac43:c954",
            "2a06:98c7::1",
        ] {
            assert!(is_cloudflare(ip), "{ip}");
        }
        for ip in [
            "185.176.228.124",
            "104.28.0.1",
            "172.72.0.1",
            "2606:4701::1",
            "2a06:98c8::1",
            "",
        ] {
            assert!(!is_cloudflare(ip), "{ip}");
        }
    }

    #[test]
    fn routes_become_files() {
        let routes = [
            Route {
                host: "A.example.com".into(),
                tls: "auto".into(),
                handler: Handler::Upstreams(vec!["c-0:3000".into(), "c-1:3000".into()]),
            },
            Route {
                host: "c.1.2.3.4.sslip.io".into(),
                tls: "off".into(),
                handler: Handler::Upstreams(vec!["d:80".into()]),
            },
            Route {
                host: "www.example.com".into(),
                tls: "internal".into(),
                handler: Handler::Redirect("https://a.example.com".into()),
            },
        ];
        assert_eq!(
            files(&routes),
            "a.example.com/u0=c-0:3000\na.example.com/u1=c-1:3000\na.example.com/tls\na.example.com/acme\n\
             c.1.2.3.4.sslip.io/u0=d:80\n\
             www.example.com/to=https:a.example.com\nwww.example.com/tls\n"
        );
    }

    #[test]
    fn the_configuration_names_no_host() {
        let c = render(&[], None);
        let plain = c.to_string();
        assert_eq!(c, render(&[], Some("")), "stays the same between syncs");
        let tls = &c["apps"]["tls"];
        assert_eq!(tls["automation"]["policies"][0]["on_demand"], true);
        assert!(tls["certificates"].is_null());
        // Twenty upstreams deep, and the deepest route sends to all of them.
        assert!(plain.contains(r#"{"dial":"{http.regexp.u19.1}"}"#) && !plain.contains("u20"));

        let c = render(&["b.test.dev".into()], Some("ops@example.com"));
        let policies = &c["apps"]["tls"]["automation"]["policies"];
        assert_eq!(policies[0]["subjects"][0], "b.test.dev");
        assert_eq!(policies[1]["issuers"][0]["email"], "ops@example.com");
        assert_eq!(
            c["apps"]["tls"]["certificates"]["automate"][0],
            "b.test.dev"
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
