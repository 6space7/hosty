//! Model Context Protocol server. Every tool is a thin mapping onto one REST call, so permissions,
//! validation and behaviour are exactly those of the API. Deleting things is left to humans.
use crate::app::Ctx;
use anyhow::{bail, Result};
use axum::{
    body::Body,
    extract::State,
    http::{header, HeaderMap, Method, Request, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use http_body_util::BodyExt;
use serde_json::{json, Value};
use std::future::Future;
use tower::ServiceExt;

struct Tool {
    name: &'static str,
    description: &'static str,
    /// (name, JSON type, required, description)
    params: &'static [(&'static str, &'static str, bool, &'static str)],
    read_only: bool,
}

const SERVICE: (&str, &str, bool, &str) = (
    "service_id",
    "string",
    true,
    "Service id (svc_…), from list_projects",
);
const DEPLOYMENT: (&str, &str, bool, &str) =
    ("deployment_id", "string", true, "Deployment id (dpl_…)");
const TAIL: (&str, &str, bool, &str) = (
    "tail",
    "integer",
    false,
    "Number of lines from the end, 100 by default",
);

const TOOLS: &[Tool] = &[
    Tool { name: "list_projects", description: "List all projects with their services, status and URLs. Start here to find ids.", params: &[], read_only: true },
    Tool { name: "list_servers", description: "List servers with status and current resource usage.", params: &[], read_only: true },
    Tool { name: "list_templates", description: "List one-click service templates and database engines.", params: &[], read_only: true },
    Tool { name: "get_service", description: "Get configuration, health, domains and latest deployment of a service.", params: &[SERVICE], read_only: true },
    Tool { name: "list_deployments", description: "List recent deployments of a service, newest first.", params: &[SERVICE], read_only: true },
    Tool { name: "get_deployment", description: "Get the status of a deployment. Poll this after deploying until status is ready, failed or canceled.", params: &[DEPLOYMENT], read_only: true },
    Tool { name: "get_deployment_logs", description: "Read the build and release log of a deployment. Use it to find out why a deployment failed.", params: &[DEPLOYMENT, TAIL], read_only: true },
    Tool { name: "get_service_logs", description: "Read recent runtime output of a service.", params: &[SERVICE, TAIL], read_only: true },
    Tool { name: "list_variables", description: "List the names of a service's environment variables. Values are not returned.", params: &[SERVICE], read_only: true },
    Tool { name: "detect_repository", description: "Inspect a public Git repository and suggest how to deploy it.", params: &[("url", "string", true, "https:// address"), ("branch", "string", false, "Branch"), ("root", "string", false, "Subdirectory")], read_only: true },
    Tool { name: "create_project", description: "Create a project.", params: &[("name", "string", true, "Name"), ("description", "string", false, "Description")], read_only: false },
    Tool {
        name: "create_service",
        description: "Add a service to a project and deploy it. Give exactly one of repository, image, engine or template.",
        params: &[
            ("project_id", "string", true, "Project id or slug"),
            ("name", "string", false, "Name; also the private DNS name"),
            ("repository", "string", false, "Git repository address"),
            ("branch", "string", false, "Branch of the repository"),
            ("root", "string", false, "Subdirectory of the repository"),
            ("image", "string", false, "Docker image, e.g. nginx:1.27"),
            ("engine", "string", false, "postgres, mysql, mariadb, redis, valkey or mongodb"),
            ("template", "string", false, "Template id from list_templates"),
            ("port", "integer", false, "Port the application listens on"),
            ("variables", "object", false, "Environment variables. ${{service.KEY}} refers to another service, e.g. ${{postgres.DATABASE_URL}}"),
        ],
        read_only: false,
    },
    Tool { name: "deploy_service", description: "Deploy the latest version of a service.", params: &[SERVICE, ("branch", "string", false, "Branch"), ("commit", "string", false, "Commit")], read_only: false },
    Tool { name: "rollback", description: "Return a service to the exact release of an earlier deployment.", params: &[DEPLOYMENT], read_only: false },
    Tool { name: "set_variables", description: "Create or change environment variables of a service. They take effect with the next deployment.", params: &[SERVICE, ("variables", "object", true, "Names and values")], read_only: false },
    Tool { name: "add_domain", description: "Attach a domain to a service. HTTPS is set up automatically once DNS points to the server.", params: &[SERVICE, ("host", "string", true, "Domain name")], read_only: false },
    Tool { name: "control_service", description: "Start, stop or restart a service.", params: &[SERVICE, ("action", "string", true, "start, stop or restart")], read_only: false },
    Tool { name: "create_backup", description: "Back up a database or the volumes of a service now.", params: &[SERVICE], read_only: false },
];

fn tool_list() -> Value {
    let list = TOOLS.iter().map(|t| {
        let props: serde_json::Map<String, Value> = t
            .params
            .iter()
            .map(|(n, ty, _, d)| (n.to_string(), json!({ "type": ty, "description": d })))
            .collect();
        let required: Vec<&str> = t.params.iter().filter(|p| p.2).map(|p| p.0).collect();
        json!({
            "name": t.name, "description": t.description,
            "inputSchema": { "type": "object", "properties": props, "required": required },
            "annotations": { "readOnlyHint": t.read_only, "destructiveHint": false }
        })
    });
    json!({ "tools": list.collect::<Vec<_>>() })
}

/// Maps a tool call to an API request.
fn to_request(name: &str, a: &Value) -> Result<(Method, String, Option<Value>)> {
    let Some(tool) = TOOLS.iter().find(|t| t.name == name) else {
        bail!("Unknown tool {name}")
    };
    for (p, ..) in tool.params.iter().filter(|p| p.2) {
        if a[*p].is_null() {
            bail!("Missing argument {p}");
        }
    }
    let seg = |k: &str| crate::docker::encode(a[k].as_str().unwrap_or_default());
    let svc = |rest: &str| format!("/services/{}{rest}", seg("service_id"));
    let dpl = |rest: &str| format!("/deployments/{}{rest}", seg("deployment_id"));
    let tail = a["tail"].as_u64().unwrap_or(100);
    let vars = || {
        let entries = a["variables"].as_object().into_iter().flatten();
        entries.map(|(k, v)| json!({ "key": k, "value": v.as_str().map(String::from).unwrap_or_else(|| v.to_string()) })).collect::<Vec<_>>()
    };
    let get = |p: String| (Method::GET, p, None);
    Ok(match name {
        "list_projects" => get("/projects".into()),
        "list_servers" => get("/servers".into()),
        "list_templates" => get("/templates".into()),
        "get_service" => get(svc("")),
        "list_deployments" => get(svc("/deployments")),
        "get_deployment" => get(dpl("")),
        "get_deployment_logs" => get(dpl(&format!("/logs?tail={tail}"))),
        "get_service_logs" => get(svc(&format!("/logs?tail={tail}"))),
        "list_variables" => get(svc("/variables")),
        "detect_repository" => {
            let source = json!({ "type": "git", "url": a["url"], "branch": a["branch"].as_str().unwrap_or(""), "root": a["root"].as_str().unwrap_or("") });
            (
                Method::POST,
                "/git/detect".into(),
                Some(json!({ "source": source })),
            )
        }
        "create_project" => (
            Method::POST,
            "/projects".into(),
            Some(json!({ "name": a["name"], "description": a["description"] })),
        ),
        "create_service" => {
            let given = ["repository", "image", "engine", "template"]
                .iter()
                .filter(|k| a[**k].is_string())
                .count();
            if given != 1 {
                bail!("Give exactly one of repository, image, engine or template");
            }
            let mut body = json!({ "name": a["name"], "engine": a["engine"], "template": a["template"], "variables": vars() });
            let source = if a["repository"].is_string() {
                json!({ "type": "git", "url": a["repository"], "branch": a["branch"].as_str().unwrap_or(""), "root": a["root"].as_str().unwrap_or("") })
            } else {
                json!({ "type": "image", "image": a["image"].as_str().unwrap_or("") })
            };
            if a["repository"].is_string() || a["image"].is_string() {
                body["config"] = json!({ "source": source, "port": a["port"] });
            }
            (
                Method::POST,
                format!("/projects/{}/services", seg("project_id")),
                Some(body),
            )
        }
        "deploy_service" => (
            Method::POST,
            svc("/deploy"),
            Some(json!({ "branch": a["branch"], "commit": a["commit"] })),
        ),
        "rollback" => (Method::POST, dpl("/rollback"), None),
        "set_variables" => (
            Method::PUT,
            svc("/variables"),
            Some(json!({ "variables": vars() })),
        ),
        "add_domain" => (
            Method::POST,
            svc("/domains"),
            Some(json!({ "host": a["host"] })),
        ),
        "control_service" => match a["action"].as_str() {
            Some(action @ ("start" | "stop" | "restart")) => {
                (Method::POST, svc(&format!("/{action}")), None)
            }
            _ => bail!("action must be start, stop or restart"),
        },
        "create_backup" => (Method::POST, svc("/backups"), None),
        _ => bail!("Unknown tool {name}"),
    })
}

/// Shortens responses to what is useful in a model's context.
fn condense(name: &str, v: Value) -> Value {
    let pick = |v: &Value, keys: &[&str]| -> Value {
        keys.iter()
            .filter(|k| !v[**k].is_null())
            .map(|k| (k.to_string(), v[*k].clone()))
            .collect::<serde_json::Map<_, _>>()
            .into()
    };
    let service = |s: &Value| {
        let mut o = pick(s, &["id", "name", "slug", "kind", "url"]);
        o["state"] = s["health"]["state"].clone();
        o["latest_deployment"] = pick(&s["latest_deployment"], &["id", "status", "error"]);
        o
    };
    let each = |v: &Value, f: &dyn Fn(&Value) -> Value| {
        Value::from(
            v.as_array()
                .into_iter()
                .flatten()
                .map(f)
                .collect::<Vec<_>>(),
        )
    };
    const DEPLOY: [&str; 9] = [
        "id",
        "status",
        "trigger",
        "branch",
        "commit_sha",
        "commit_message",
        "error",
        "url",
        "active",
    ];
    match name {
        "list_projects" => each(&v, &|p| {
            let mut o = pick(p, &["id", "name", "slug", "description"]);
            o["services"] = each(&p["services"], &service);
            o
        }),
        "list_servers" => each(&v, &|s| {
            pick(
                s,
                &[
                    "id",
                    "name",
                    "host",
                    "status",
                    "status_message",
                    "info",
                    "usage",
                    "service_count",
                ],
            )
        }),
        "list_templates" => {
            let engines: Vec<Value> = crate::engines::ENGINES
                .iter()
                .map(|e| json!({ "engine": e.id, "name": e.name, "versions": e.versions }))
                .collect();
            json!({ "templates": each(&v, &|t| pick(t, &["id", "name", "description", "category"])), "engines": engines })
        }
        "list_deployments" => each(&v, &|d| pick(d, &DEPLOY)),
        "get_deployment" | "deploy_service" | "rollback" => pick(&v, &DEPLOY),
        "create_service" => {
            let mut o = service(&v);
            o["warning"] = v["warning"].clone();
            o
        }
        "list_variables" => each(&v, &|x| pick(x, &["key", "target"])),
        "get_deployment_logs" => {
            let lines: Vec<&str> = v["lines"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|l| l["text"].as_str())
                .collect();
            json!({ "status": v["status"], "error": v["error"], "log": lines.join("\n") })
        }
        "get_service_logs" => v
            .as_array()
            .into_iter()
            .flatten()
            .map(|l| {
                format!(
                    "{} {}",
                    l["ts"].as_str().unwrap_or(""),
                    l["text"].as_str().unwrap_or("")
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
            .into(),
        _ => v,
    }
}

/// Handles one JSON-RPC message. `None` means it was a notification.
pub async fn handle<F, Fut>(msg: &Value, call: F) -> Option<Value>
where
    F: FnOnce(Method, String, Option<Value>) -> Fut,
    Fut: Future<Output = Result<Value>>,
{
    let id = msg.get("id").filter(|i| !i.is_null())?.clone();
    let result = match msg["method"].as_str().unwrap_or_default() {
        "initialize" => json!({
            "protocolVersion": msg["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "hosty", "version": env!("CARGO_PKG_VERSION") },
            "instructions": "Hosty deploys applications, databases and services on the user's own servers. Call list_projects first to find ids. After deploying, poll get_deployment; if it failed, read get_deployment_logs."
        }),
        "ping" => json!({}),
        "tools/list" => tool_list(),
        "tools/call" => {
            let name = msg["params"]["name"].as_str().unwrap_or_default();
            let outcome = match to_request(name, &msg["params"]["arguments"]) {
                Ok((method, path, body)) => call(method, path, body).await,
                Err(e) => Err(e),
            };
            match outcome {
                Ok(v) => {
                    let v = condense(name, v);
                    let text = v
                        .as_str()
                        .map(String::from)
                        .unwrap_or_else(|| serde_json::to_string_pretty(&v).unwrap_or_default());
                    json!({ "content": [{ "type": "text", "text": text }] })
                }
                Err(e) => {
                    json!({ "content": [{ "type": "text", "text": format!("{e:#}") }], "isError": true })
                }
            }
        }
        _ => {
            return Some(
                json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "Method not found" } }),
            )
        }
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// Streamable HTTP transport, stateless: one JSON response per request.
pub async fn http(State(ctx): State<Ctx>, headers: HeaderMap, Json(msg): Json<Value>) -> Response {
    let call = |method: Method, path: String, body: Option<Value>| async move {
        let mut req = Request::builder()
            .method(method)
            .uri(format!("/api/v1{path}"))
            .header(header::CONTENT_TYPE, "application/json");
        for k in [
            "authorization",
            "cookie",
            "origin",
            "host",
            "sec-fetch-site",
        ] {
            if let Some(v) = headers.get(k) {
                req = req.header(k, v);
            }
        }
        let req = req.body(body.map_or_else(Body::empty, |b| Body::from(b.to_string())))?;
        let res = crate::api::router(ctx).oneshot(req).await?;
        let success = res.status().is_success();
        let bytes = res.into_body().collect().await?.to_bytes();
        let v: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        if !success {
            bail!("{}", v["error"].as_str().unwrap_or("The request failed"));
        }
        Ok(v)
    };
    match handle(&msg, call).await {
        Some(v) => Json(v).into_response(),
        None => StatusCode::ACCEPTED.into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_tool_maps_to_an_existing_route() {
        for t in TOOLS {
            let args: serde_json::Map<String, Value> = t
                .params
                .iter()
                .filter(|p| p.2 || p.0 == "image")
                .map(|(n, ..)| {
                    (
                        n.to_string(),
                        if *n == "action" {
                            "stop".into()
                        } else if *n == "variables" {
                            json!({})
                        } else {
                            "x".into()
                        },
                    )
                })
                .collect();
            let (method, path, _) = to_request(t.name, &args.into()).unwrap();
            let path = path.split('?').next().unwrap().to_string();
            let matches = crate::api::ROUTES.iter().any(|(m, r, access, _)| {
                let (a, b): (Vec<_>, Vec<_>) = (path.split('/').collect(), r.split('/').collect());
                let same = a.len() == b.len()
                    && a.iter().zip(&b).all(|(x, y)| x == y || y.starts_with('{'));
                // `readOnlyHint` must be truthful.
                same && *m == method.as_str().to_lowercase()
                    && (*access == crate::api::Access::Viewer
                        || !t.read_only
                        || t.name == "detect_repository")
            });
            assert!(matches, "{} → {method} {path}", t.name);
        }
    }
}
