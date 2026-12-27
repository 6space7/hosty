//! The command line client. It talks to any Hosty instance through the REST API.
use anyhow::{anyhow, bail, Context, Result};
use clap::Subcommand;
use futures_util::StreamExt;
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    io::{BufRead, IsTerminal, Write},
    path::{Path, PathBuf},
};

#[derive(Subcommand)]
pub enum Command {
    /// Sign in to a Hosty instance with an API token
    Login {
        url: String,
        #[arg(long, env = "HOSTY_TOKEN")]
        token: Option<String>,
    },
    /// List projects and their services
    Projects,
    /// Deploy the current directory, creating an application on first use
    Up {
        #[arg(default_value = ".")]
        dir: PathBuf,
        /// Project to create the application in (default: directory name)
        #[arg(long)]
        project: Option<String>,
        #[arg(long)]
        name: Option<String>,
        /// Return as soon as the deployment is queued
        #[arg(long)]
        detach: bool,
    },
    /// Deploy the latest version of a service
    Deploy {
        service: Option<String>,
        #[arg(long)]
        branch: Option<String>,
        #[arg(long)]
        detach: bool,
    },
    /// Show runtime logs
    Logs {
        service: Option<String>,
        #[arg(short, long)]
        follow: bool,
        #[arg(short = 'n', long, default_value_t = 100)]
        lines: u32,
    },
    /// Show the state of a service and its recent deployments
    Status {
        service: Option<String>,
    },
    /// Return to an earlier release (default: the previous one)
    Rollback {
        service: Option<String>,
        #[arg(long)]
        to: Option<String>,
    },
    /// Manage environment variables
    Env {
        #[command(subcommand)]
        action: EnvAction,
        #[arg(long, global = true)]
        service: Option<String>,
    },
    /// Add a domain to a service
    Domain {
        host: String,
        #[arg(long)]
        service: Option<String>,
    },
    /// Start, stop or restart a service
    Start {
        service: Option<String>,
    },
    Stop {
        service: Option<String>,
    },
    Restart {
        service: Option<String>,
    },
    /// Call any API endpoint, e.g. `hosty api GET /projects`
    Api {
        method: String,
        path: String,
        body: Option<String>,
    },
    /// Serve the Model Context Protocol on stdio for AI assistants
    Mcp,
}

#[derive(Subcommand)]
pub enum EnvAction {
    /// Print variables in .env format
    List,
    /// Set variables: KEY=VALUE …
    Set {
        pairs: Vec<String>,
    },
    /// Import a .env file
    Import {
        file: PathBuf,
    },
    Rm {
        key: String,
    },
}

#[derive(Serialize, Deserialize)]
struct Login {
    url: String,
    token: String,
}

#[derive(Serialize, Deserialize)]
struct Link {
    service_id: String,
}
const LINK: &str = ".hosty.json";

fn login_path() -> Result<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".config")));
    Ok(base.context("HOME is not set")?.join("hosty/config.json"))
}

struct Client {
    http: reqwest::Client,
    login: Login,
}

impl Client {
    fn open() -> Result<Self> {
        let login = match (std::env::var("HOSTY_URL"), std::env::var("HOSTY_TOKEN")) {
            (Ok(url), Ok(token)) => Login { url, token },
            _ => {
                let text = std::fs::read_to_string(login_path()?)
                    .map_err(|_| anyhow!("Not signed in. Run `hosty login <url>` first."))?;
                serde_json::from_str(&text)?
            }
        };
        Ok(Self {
            http: reqwest::Client::new(),
            login,
        })
    }

    fn request(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.http
            .request(
                method,
                format!("{}/api/v1{path}", self.login.url.trim_end_matches('/')),
            )
            .bearer_auth(&self.login.token)
    }

    async fn send(&self, req: reqwest::RequestBuilder) -> Result<Value> {
        let res = req
            .send()
            .await
            .map_err(|e| anyhow!("Could not reach {}: {}", self.login.url, e.without_url()))?;
        let ok = res.status().is_success();
        let status = res.status();
        let v: Value = res.json().await.unwrap_or(Value::Null);
        if !ok {
            bail!(
                "{}",
                v["error"]
                    .as_str()
                    .map(String::from)
                    .unwrap_or_else(|| status.to_string())
            );
        }
        Ok(v)
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let req = self.request(method, path);
        self.send(if let Some(b) = body {
            req.json(&b)
        } else {
            req
        })
        .await
    }
    async fn get(&self, path: &str) -> Result<Value> {
        self.call(Method::GET, path, None).await
    }
    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        self.call(Method::POST, path, Some(body)).await
    }

    /// Accepts an id, `project/service`, a unique service name, or falls back to the linked directory.
    async fn service(&self, wanted: Option<&str>) -> Result<Value> {
        let Some(wanted) = wanted else {
            let link: Link = std::fs::read_to_string(LINK)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok())
                .context("Name a service, or run this in a directory deployed with `hosty up`")?;
            return self.get(&format!("/services/{}", link.service_id)).await;
        };
        let all = self.get("/services").await?;
        let hits: Vec<&Value> = all
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| {
                let full = format!(
                    "{}/{}",
                    s["project"]["slug"].as_str().unwrap_or(""),
                    s["slug"].as_str().unwrap_or("")
                );
                s["id"] == wanted || s["slug"] == wanted || full == wanted
            })
            .collect();
        match hits.as_slice() {
            [one] => Ok((*one).clone()),
            [] => bail!("No service named “{wanted}”. `hosty projects` lists them."),
            _ => bail!("Several services are named “{wanted}”. Use project/service."),
        }
    }

    /// Calls `on` for each server-sent event until the stream ends.
    async fn stream(&self, path: &str, mut on: impl FnMut(&str, &str)) -> Result<()> {
        let res = self
            .request(Method::GET, path)
            .send()
            .await?
            .error_for_status()?;
        let mut body = res.bytes_stream();
        let mut buf = Vec::new();
        let (mut event, mut data) = (String::new(), String::new());
        while let Some(chunk) = body.next().await {
            buf.extend_from_slice(&chunk?);
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let line: Vec<u8> = buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line);
                let line = line.trim_end();
                if let Some(v) = line.strip_prefix("event:") {
                    event = v.trim().into();
                } else if let Some(v) = line.strip_prefix("data:") {
                    data.push_str(v.strip_prefix(' ').unwrap_or(v));
                } else if line.is_empty() && !data.is_empty() {
                    on(&event, &data);
                    event.clear();
                    data.clear();
                }
            }
        }
        Ok(())
    }

    async fn follow(&self, deployment: &str) -> Result<()> {
        let color = std::io::stdout().is_terminal();
        self.stream(
            &format!("/deployments/{deployment}/logs/stream"),
            |event, data| {
                let v: Value = serde_json::from_str(data).unwrap_or_default();
                let text = v["text"].as_str().unwrap_or_default();
                match (event, v["stream"].as_str()) {
                    ("end", _) => {}
                    (_, Some("step")) if color => println!("\x1b[1m▸ {text}\x1b[0m"),
                    (_, Some("step")) => println!("> {text}"),
                    (_, Some("error")) if color => println!("\x1b[31m{text}\x1b[0m"),
                    _ => println!("  {text}"),
                }
            },
        )
        .await?;
        let d = self.get(&format!("/deployments/{deployment}")).await?;
        match d["status"].as_str() {
            Some("ready") => {
                println!(
                    "\nReady{}",
                    d["url"]
                        .as_str()
                        .map(|u| format!(": {u}"))
                        .unwrap_or_default()
                );
                Ok(())
            }
            Some(status) => bail!("Deployment {status}"),
            None => bail!("Deployment status unknown"),
        }
    }

    async fn finish(&self, d: &Value, detach: bool) -> Result<()> {
        let id = d["id"].as_str().context("unexpected response")?;
        if detach {
            println!("{id}");
            return Ok(());
        }
        self.follow(id).await
    }
}

fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap_or_default()
}

/// Packs a directory, honouring .gitignore when it is a repository.
async fn pack(dir: &Path) -> Result<Vec<u8>> {
    let listed = tokio::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-files", "-z", "-co", "--exclude-standard"])
        .output()
        .await;
    let mut tar = tokio::process::Command::new("tar");
    tar.arg("-C").arg(dir);
    let mut names = Vec::new();
    match listed {
        Ok(out) if out.status.success() => {
            for name in out.stdout.split(|b| *b == 0).filter(|n| !n.is_empty()) {
                // Tracked files may have been deleted from disk.
                let path = String::from_utf8_lossy(name);
                if dir.join(&*path).symlink_metadata().is_ok() && path != LINK {
                    names.extend_from_slice(name);
                    names.push(0);
                }
            }
            if names.is_empty() {
                bail!("There are no files to deploy");
            }
            tar.args(["--null", "-T", "-", "-czf", "-"]);
        }
        _ => {
            tar.args([
                "--exclude=./.git",
                "--exclude=node_modules",
                "--exclude=./target",
                "--exclude=.env",
                "--exclude=.env.local",
                "-czf",
                "-",
                ".",
            ]);
        }
    }
    let mut child = tar
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .context("tar is required")?;
    let mut stdin = child.stdin.take().expect("piped");
    let feed = async move {
        use tokio::io::AsyncWriteExt;
        let _ = stdin.write_all(&names).await;
    };
    let (_, out) = tokio::join!(feed, child.wait_with_output());
    let out = out?;
    if !out.status.success() {
        bail!("Could not pack the directory");
    }
    Ok(out.stdout)
}

fn quote(value: &str) -> String {
    if !value.is_empty()
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-./:@%+,=".contains(c))
    {
        return value.into();
    }
    format!(
        "\"{}\"",
        value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
    )
}

pub async fn run(cmd: Command) -> Result<()> {
    if let Command::Login { url, token } = cmd {
        let url = if url.contains("://") {
            url
        } else {
            format!("https://{url}")
        };
        let token = match token {
            Some(t) => t,
            None => {
                eprint!("API token (Settings → API tokens): ");
                std::io::stderr().flush()?;
                let mut line = String::new();
                std::io::stdin().lock().read_line(&mut line)?;
                line.trim().to_string()
            }
        };
        let client = Client {
            http: reqwest::Client::new(),
            login: Login { url, token },
        };
        let me = client.get("/me").await?;
        let path = login_path()?;
        std::fs::create_dir_all(path.parent().expect("has parent"))?;
        crate::app::write_private(
            &path,
            serde_json::to_string_pretty(&client.login)?.as_bytes(),
        )?;
        println!("Signed in as {}", me["email"].as_str().unwrap_or_default());
        return Ok(());
    }
    let c = Client::open()?;
    match cmd {
        Command::Login { .. } => unreachable!("handled above"),
        Command::Projects => {
            for p in c.get("/projects").await?.as_array().into_iter().flatten() {
                println!("{}", p["name"].as_str().unwrap_or_default());
                for s in p["services"].as_array().into_iter().flatten() {
                    let name = format!(
                        "{}/{}",
                        p["slug"].as_str().unwrap_or(""),
                        s["slug"].as_str().unwrap_or("")
                    );
                    println!(
                        "  {name:<32} {:<10} {}",
                        s["health"]["state"].as_str().unwrap_or(""),
                        s["url"].as_str().unwrap_or("")
                    );
                }
            }
        }
        Command::Up {
            dir,
            project,
            name,
            detach,
        } => {
            let link = dir.join(LINK);
            let linked: Option<Link> = std::fs::read_to_string(&link)
                .ok()
                .and_then(|t| serde_json::from_str(&t).ok());
            let service = match linked {
                Some(l) => l.service_id,
                None => {
                    let folder = dir
                        .canonicalize()?
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "app".into());
                    let wanted = project.unwrap_or_else(|| folder.clone());
                    let existing = c
                        .get("/projects")
                        .await?
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|p| {
                            p["slug"] == wanted.as_str()
                                || p["name"] == wanted.as_str()
                                || p["id"] == wanted.as_str()
                        })
                        .cloned();
                    let project = match existing {
                        Some(p) => p,
                        None => c.post("/projects", json!({ "name": wanted })).await?,
                    };
                    let body = json!({ "name": name.unwrap_or(folder), "config": { "source": { "type": "upload" } } });
                    let s = c
                        .post(&format!("/projects/{}/services", id(&project)), body)
                        .await?;
                    println!(
                        "Created {}/{}",
                        project["slug"].as_str().unwrap_or(""),
                        s["slug"].as_str().unwrap_or("")
                    );
                    std::fs::write(
                        &link,
                        serde_json::to_string_pretty(&Link {
                            service_id: id(&s).into(),
                        })? + "\n",
                    )?;
                    id(&s).to_string()
                }
            };
            let archive = pack(&dir).await?;
            println!("Uploading {:.1} MB", archive.len() as f64 / 1e6);
            let d = c
                .send(
                    c.request(Method::POST, &format!("/services/{service}/upload"))
                        .body(archive),
                )
                .await?;
            c.finish(&d, detach).await?;
        }
        Command::Deploy {
            service,
            branch,
            detach,
        } => {
            let s = c.service(service.as_deref()).await?;
            let d = c
                .post(
                    &format!("/services/{}/deploy", id(&s)),
                    json!({ "branch": branch }),
                )
                .await?;
            c.finish(&d, detach).await?;
        }
        Command::Logs {
            service,
            follow,
            lines,
        } => {
            let s = c.service(service.as_deref()).await?;
            let print = |v: &Value| {
                println!(
                    "{} {}",
                    v["ts"]
                        .as_str()
                        .map(|t| t.get(..19).unwrap_or(t))
                        .unwrap_or(""),
                    v["text"].as_str().unwrap_or("")
                )
            };
            if follow {
                c.stream(
                    &format!("/services/{}/logs/stream?tail={lines}", id(&s)),
                    |_, d| print(&serde_json::from_str(d).unwrap_or_default()),
                )
                .await?;
            } else {
                c.get(&format!("/services/{}/logs?tail={lines}", id(&s)))
                    .await?
                    .as_array()
                    .into_iter()
                    .flatten()
                    .for_each(print);
            }
        }
        Command::Status { service } => {
            let s = c.service(service.as_deref()).await?;
            println!(
                "{} · {}",
                s["name"].as_str().unwrap_or(""),
                s["health"]["state"].as_str().unwrap_or("")
            );
            for d in s["domains"].as_array().into_iter().flatten() {
                println!("  {}", d["host"].as_str().unwrap_or(""));
            }
            for d in c
                .get(&format!("/services/{}/deployments", id(&s)))
                .await?
                .as_array()
                .into_iter()
                .flatten()
                .take(10)
            {
                let mark = if d["active"] == true { "●" } else { " " };
                println!(
                    "{mark} {}  {:<9} {:<12} {}",
                    id(d),
                    d["status"].as_str().unwrap_or(""),
                    d["trigger"].as_str().unwrap_or(""),
                    d["commit_message"].as_str().unwrap_or("")
                );
            }
        }
        Command::Rollback { service, to } => {
            let target = match to {
                Some(t) => t,
                None => {
                    let s = c.service(service.as_deref()).await?;
                    let all = c.get(&format!("/services/{}/deployments", id(&s))).await?;
                    let found = all
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|d| d["can_rollback"] == true)
                        .map(|d| id(d).to_string());
                    found.context("There is no earlier release to return to")?
                }
            };
            let d = c
                .post(&format!("/deployments/{target}/rollback"), json!({}))
                .await?;
            c.finish(&d, false).await?;
        }
        Command::Env { action, service } => {
            let s = c.service(service.as_deref()).await?;
            let base = format!("/services/{}/variables", id(&s));
            match action {
                EnvAction::List => {
                    for v in c.get(&base).await?.as_array().into_iter().flatten() {
                        println!(
                            "{}={}",
                            v["key"].as_str().unwrap_or(""),
                            v["value"].as_str().map(quote).unwrap_or_default()
                        );
                    }
                    return Ok(());
                }
                EnvAction::Set { pairs } => {
                    let vars: Result<Vec<Value>> = pairs
                        .iter()
                        .map(|p| {
                            p.split_once('=')
                                .map(|(k, v)| json!({ "key": k, "value": v }))
                                .with_context(|| format!("“{p}” is not KEY=VALUE"))
                        })
                        .collect();
                    c.call(Method::PUT, &base, Some(json!({ "variables": vars? })))
                        .await?;
                }
                EnvAction::Import { file } => {
                    c.call(
                        Method::PUT,
                        &base,
                        Some(json!({ "raw": std::fs::read_to_string(file)? })),
                    )
                    .await?;
                }
                EnvAction::Rm { key } => {
                    c.call(Method::DELETE, &format!("{base}/{key}"), None)
                        .await?;
                }
            }
            println!("Saved. Run `hosty deploy` to apply.");
        }
        Command::Domain { host, service } => {
            let s = c.service(service.as_deref()).await?;
            let d = c
                .post(
                    &format!("/services/{}/domains", id(&s)),
                    json!({ "host": host }),
                )
                .await?;
            let check = c.get(&format!("/domains/{}/check", id(&d))).await?;
            if check["ok"] == true {
                println!("https://{host} is ready; the certificate is issued on the first visit.");
            } else {
                println!(
                    "Added. Create a DNS record: {host} → {}",
                    check["expected"].as_str().unwrap_or("")
                );
            }
        }
        Command::Start { service } => act(&c, service, "start").await?,
        Command::Stop { service } => act(&c, service, "stop").await?,
        Command::Restart { service } => act(&c, service, "restart").await?,
        Command::Api { method, path, body } => {
            let body = body
                .map(|b| serde_json::from_str(&b))
                .transpose()
                .context("the body must be JSON")?;
            let v = c.call(method.to_uppercase().parse()?, &path, body).await?;
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        Command::Mcp => {
            use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
            let mut lines = tokio::io::BufReader::new(tokio::io::stdin()).lines();
            let mut out = tokio::io::stdout();
            while let Some(line) = lines.next_line().await? {
                let Ok(msg) = serde_json::from_str::<Value>(&line) else {
                    continue;
                };
                let c = &c;
                if let Some(reply) =
                    crate::mcp::handle(&msg, |m, p, b| async move { c.call(m, &p, b).await }).await
                {
                    out.write_all(format!("{reply}\n").as_bytes()).await?;
                    out.flush().await?;
                }
            }
        }
    }
    Ok(())
}

async fn act(c: &Client, service: Option<String>, action: &str) -> Result<()> {
    let s = c.service(service.as_deref()).await?;
    c.post(&format!("/services/{}/{action}", id(&s)), json!({}))
        .await?;
    println!("Done");
    Ok(())
}
