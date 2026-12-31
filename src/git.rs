//! Git checkout and the GitHub / GitLab APIs (cloud and self-hosted).
use crate::{app::Ctx, crypto, models::*};
use anyhow::{anyhow, bail, Context, Result};
use base64::{engine::general_purpose::STANDARD as B64, Engine};
use reqwest::Method;
use serde::Serialize;
use serde_json::{json, Value};
use std::{path::Path, process::Stdio, time::Duration};

#[derive(Debug, Clone, Default, Serialize, PartialEq)]
pub struct Commit {
    pub sha: String,
    pub message: String,
    pub author: String,
    pub branch: String,
}

pub fn validate_url(url: &str) -> Result<()> {
    let ok = ["https://", "http://", "ssh://", "git@"]
        .iter()
        .any(|p| url.starts_with(p));
    if !ok || url.contains(char::is_whitespace) {
        bail!("Enter a repository address starting with https:// or git@");
    }
    Ok(())
}

fn valid_ref(r: &str) -> bool {
    !r.is_empty()
        && !r.starts_with('-')
        && !r.contains("..")
        && !r.contains(|c: char| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
}

fn connection(ctx: &Ctx, id: &str) -> Result<GitConnection> {
    ctx.db
        .one("SELECT * FROM git_connections WHERE id=?1", [id])?
        .ok_or_else(|| anyhow!("the Git connection no longer exists"))
}

fn origin(url: &str) -> Option<&str> {
    let start = url.find("://")? + 3;
    Some(&url[..url[start..].find('/').map_or(url.len(), |i| start + i)])
}

/// Shallow checkout of one branch or commit. `on_line` receives git's progress.
/// An address as it may be shown: `https://user:token@host/x` without the part before the `@`.
pub fn without_login(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.into();
    };
    let host = rest.split('/').next().unwrap_or_default();
    match host.rfind('@') {
        Some(at) if scheme.starts_with("http") => format!("{scheme}://{}", &rest[at + 1..]),
        _ => url.into(),
    }
}

pub async fn checkout(
    ctx: &Ctx,
    source: &Source,
    reference: Option<&str>,
    dest: &Path,
) -> Result<Commit> {
    let Source::Git {
        url,
        branch,
        connection_id,
        ..
    } = source
    else {
        bail!("not a Git source")
    };
    validate_url(url)?;
    let wanted = reference.unwrap_or(if branch.is_empty() { "HEAD" } else { branch });
    if !valid_ref(wanted) {
        bail!("“{wanted}” is not a valid branch or commit");
    }
    tokio::fs::create_dir_all(dest).await?;
    let mut env: Vec<(String, String)> = Vec::new();
    if let Some(id) = connection_id {
        let c = connection(ctx, id)?;
        // Only ever send the token to the host it belongs to.
        let web = if c.provider == "github" && c.base_url == "https://api.github.com" {
            "https://github.com"
        } else {
            &c.base_url
        };
        if origin(url).is_some() && origin(url) == origin(web) {
            let user = if c.provider == "github" {
                "x-access-token"
            } else {
                "oauth2"
            };
            let basic = B64.encode(format!("{user}:{}", token(ctx, &c).await?));
            // Passed through the environment so it never shows up in the process list or on disk.
            env.push(("GIT_CONFIG_COUNT".into(), "1".into()));
            env.push((
                "GIT_CONFIG_KEY_0".into(),
                format!("http.{}/.extraHeader", origin(url).unwrap_or_default()),
            ));
            env.push((
                "GIT_CONFIG_VALUE_0".into(),
                format!("Authorization: Basic {basic}"),
            ));
        }
    }
    let ssh = format!(
        "ssh -i {} -o BatchMode=yes -o StrictHostKeyChecking=accept-new -o UserKnownHostsFile={}",
        ctx.cfg.path("ssh/id_ed25519").display(),
        ctx.cfg.path("ssh/known_hosts").display()
    );
    let git = |args: Vec<String>| {
        let mut cmd = tokio::process::Command::new("git");
        cmd.arg("-C")
            .arg(dest)
            .args(args)
            .envs(env.iter().map(|(k, v)| (k, v)));
        cmd.env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_ALLOW_PROTOCOL", "http:https:ssh")
            .env("GIT_SSH_COMMAND", &ssh);
        cmd.stdin(Stdio::null()).kill_on_drop(true);
        async move {
            let out = tokio::time::timeout(Duration::from_secs(600), cmd.output())
                .await
                .map_err(|_| anyhow!("git timed out"))??;
            if !out.status.success() {
                let err = String::from_utf8_lossy(&out.stderr);
                let err = err
                    .lines()
                    .filter(|l| !l.starts_with("hint:"))
                    .collect::<Vec<_>>()
                    .join("\n");
                bail!("{}", friendly(err.trim()));
            }
            Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
        }
    };
    let s = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    git(s(&["init", "-q"])).await?;
    git(s(&["remote", "add", "origin", url])).await?;
    git(s(&["fetch", "-q", "--depth", "1", "origin", wanted]))
        .await
        .with_context(|| format!("Could not fetch {}", without_login(url)))?;
    git(s(&["checkout", "-q", "FETCH_HEAD"])).await?;
    if dest.join(".gitmodules").exists() {
        git(s(&[
            "submodule",
            "update",
            "-q",
            "--init",
            "--recursive",
            "--depth",
            "1",
        ]))
        .await
        .context("fetching submodules")?;
    }
    crate::deploy::build::refuse_links(dest, &ctx.cfg.data_dir).await?;
    let log = git(s(&["log", "-1", "--format=%H%x00%an%x00%s"])).await?;
    let mut parts = log.split('\0').map(String::from);
    let mut commit = Commit {
        sha: parts.next().unwrap_or_default(),
        author: parts.next().unwrap_or_default(),
        message: parts.next().unwrap_or_default(),
        branch: branch.clone(),
    };
    if commit.branch.is_empty() {
        let head = git(s(&["ls-remote", "--symref", "origin", "HEAD"]))
            .await
            .unwrap_or_default();
        commit.branch = head
            .lines()
            .find_map(|l| {
                l.strip_prefix("ref: refs/heads/")?
                    .split_whitespace()
                    .next()
                    .map(String::from)
            })
            .unwrap_or_else(|| "main".into());
    }
    Ok(commit)
}

fn friendly(err: &str) -> String {
    if err.contains("could not read Username")
        || err.contains("Authentication failed")
        || err.contains("Repository not found")
    {
        return "The repository does not exist or is private. Connect a Git account with access to it.".into();
    }
    if err.contains("couldn't find remote ref") {
        return "The branch or commit does not exist in this repository.".into();
    }
    err.into()
}

// --- provider APIs ---

pub fn api_base(provider: &str, base_url: &str) -> String {
    let base = base_url.trim_end_matches('/');
    match provider {
        "gitlab" => format!("{base}/api/v4"),
        _ if base == "https://api.github.com" => base.into(),
        _ => format!("{base}/api/v3"), // GitHub Enterprise Server
    }
}

pub async fn api(
    ctx: &Ctx,
    provider: &str,
    base: &str,
    token: Option<&str>,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let mut req = ctx
        .http
        .request(method, format!("{}{path}", api_base(provider, base)))
        .timeout(Duration::from_secs(20))
        .header("Accept", "application/json");
    if let Some(token) = token {
        req = req.bearer_auth(token);
    }
    if let Some(b) = body {
        req = req.json(&b);
    }
    let label = if provider == "gitlab" {
        "GitLab"
    } else {
        "GitHub"
    };
    let res = req
        .send()
        .await
        .map_err(|e| anyhow!("Could not reach {label}: {}", e.without_url()))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if !status.is_success() {
        let reason = match status.as_u16() {
            401 => "the access token was rejected".into(),
            _ => v["message"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| status.to_string()),
        };
        bail!("{label}: {reason}");
    }
    Ok(v)
}

/// The secret a connection authenticates with.
async fn token(ctx: &Ctx, c: &GitConnection) -> Result<String> {
    if c.app_id.is_some() {
        crate::github_app::installation_token(ctx, c).await
    } else {
        ctx.vault.unseal(&c.token_enc)
    }
}

async fn call(
    ctx: &Ctx,
    c: &GitConnection,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    api(
        ctx,
        &c.provider,
        &c.base_url,
        Some(&token(ctx, c).await?),
        method,
        path,
        body,
    )
    .await
}

/// Verifies a token and returns the account it belongs to.
pub async fn whoami(ctx: &Ctx, provider: &str, base: &str, token: &str) -> Result<String> {
    let v = api(ctx, provider, base, Some(token), Method::GET, "/user", None).await?;
    v["login"]
        .as_str()
        .or(v["username"].as_str())
        .map(String::from)
        .ok_or_else(|| anyhow!("unexpected response from the Git provider"))
}

pub async fn repositories(ctx: &Ctx, id: &str, query: &str) -> Result<Vec<Value>> {
    let c = connection(ctx, id)?;
    let query = query.to_lowercase();
    let mut out = Vec::new();
    if c.provider == "gitlab" {
        let path = format!(
            "/projects?membership=true&simple=true&order_by=last_activity_at&per_page=50&search={}",
            crate::docker::encode(&query)
        );
        for r in call(ctx, &c, Method::GET, &path, None)
            .await?
            .as_array()
            .into_iter()
            .flatten()
        {
            out.push(json!({ "name": r["path_with_namespace"], "url": r["http_url_to_repo"], "branch": r["default_branch"],
                             "private": r["visibility"] != "public", "updated_at": r["last_activity_at"] }));
        }
        return Ok(out);
    }
    // GitHub offers no search limited to accessible repositories, so filter pages here.
    let app = c.app_id.is_some();
    let (path, pages) = if app {
        ("/installation/repositories?", 10) // in no useful order, so all of them
    } else {
        ("/user/repos?sort=pushed&", 5)
    };
    for page in 1..=pages {
        let v = call(
            ctx,
            &c,
            Method::GET,
            &format!("{path}per_page=100&page={page}"),
            None,
        )
        .await?;
        let list = if app { &v["repositories"] } else { &v };
        let list = list.as_array().cloned().unwrap_or_default();
        for r in &list {
            if r["full_name"]
                .as_str()
                .is_some_and(|n| n.to_lowercase().contains(&query))
            {
                out.push(json!({ "name": r["full_name"], "url": r["clone_url"], "branch": r["default_branch"],
                                 "private": r["private"], "updated_at": r["pushed_at"] }));
            }
        }
        if list.len() < 100 || (!app && out.len() >= 50) {
            break;
        }
    }
    out.sort_by(|a, b| b["updated_at"].as_str().cmp(&a["updated_at"].as_str()));
    out.truncate(50);
    Ok(out)
}

fn repo_path(c: &GitConnection, repo: &str) -> String {
    if c.provider == "gitlab" {
        format!("/projects/{}", crate::docker::encode(repo))
    } else {
        format!("/repos/{repo}")
    }
}

/// The connection and repository behind a service, when it has one.
pub fn linked(ctx: &Ctx, service: &Service) -> Option<(GitConnection, String)> {
    match &service.config.source {
        Source::Git {
            connection_id: Some(id),
            repo: Some(repo),
            ..
        } => Some((connection(ctx, id).ok()?, repo.clone())),
        _ => None,
    }
}

pub async fn create_webhook(ctx: &Ctx, service: &Service) -> Result<()> {
    let Some((c, repo)) = linked(ctx, service) else {
        return Ok(());
    };
    if let Some(app) = &c.app_id {
        // The app has one webhook for all repositories.
        if crate::github_app::find(ctx, app)?.webhooks == 0 {
            bail!("GitHub could not reach this dashboard when it was connected. Set a dashboard domain, then connect GitHub again");
        }
        ctx.db.exec(
            "UPDATE services SET webhook_id='app' WHERE id=?1",
            [&service.id],
        )?;
        return Ok(());
    }
    let url = format!("{}/api/v1/webhooks/{}", ctx.dashboard_url(), service.id);
    let secret = ctx.vault.unseal(&service.webhook_secret_enc)?;
    let path = format!("{}/hooks", repo_path(&c, &repo));
    let body = if c.provider == "gitlab" {
        json!({ "url": url, "token": secret, "push_events": true, "merge_requests_events": true })
    } else {
        json!({ "name": "web", "active": true, "events": ["push", "pull_request"],
                "config": { "url": url, "content_type": "json", "secret": secret } })
    };
    let v = call(ctx, &c, Method::POST, &path, Some(body)).await?;
    ctx.db.exec(
        "UPDATE services SET webhook_id=?2 WHERE id=?1",
        [&service.id, &v["id"].to_string()],
    )?;
    Ok(())
}

pub async fn delete_webhook(ctx: &Ctx, service: &Service) -> Result<()> {
    let (Some((c, repo)), Some(hook)) = (linked(ctx, service), &service.webhook_id) else {
        return Ok(());
    };
    if c.app_id.is_some() {
        return Ok(());
    }
    call(
        ctx,
        &c,
        Method::DELETE,
        &format!("{}/hooks/{hook}", repo_path(&c, &repo)),
        None,
    )
    .await
    .map(drop)
}

/// Reports a deployment on the commit. `state` is one of pending, success, failure.
pub async fn commit_status(
    ctx: &Ctx,
    service: &Service,
    d: &Deployment,
    state: &str,
    target: &str,
) -> Result<()> {
    let (Some((c, repo)), Some(sha)) = (linked(ctx, service), &d.commit_sha) else {
        return Ok(());
    };
    let context = format!(
        "hosty/{}{}",
        service.slug,
        if d.preview_id.is_some() {
            "-preview"
        } else {
            ""
        }
    );
    let (path, state) = if c.provider == "gitlab" {
        let state = match state {
            "pending" => "running",
            "failure" => "failed",
            s => s,
        };
        (format!("{}/statuses/{sha}", repo_path(&c, &repo)), state)
    } else {
        (format!("/repos/{repo}/statuses/{sha}"), state)
    };
    let body = json!({ "state": state, "target_url": target, "context": context, "description": "Deployment on Hosty" });
    call(ctx, &c, Method::POST, &path, Some(body))
        .await
        .map(drop)
}

/// Creates the preview comment on a pull request, or updates it in place.
pub async fn preview_comment(ctx: &Ctx, service: &Service, p: &Preview, text: &str) -> Result<()> {
    let Some((c, repo)) = linked(ctx, service) else {
        return Ok(());
    };
    let body = Some(json!({ "body": text }));
    let base = repo_path(&c, &repo);
    let (create, update) = if c.provider == "gitlab" {
        let notes = format!("{base}/merge_requests/{}/notes", p.number);
        (notes.clone(), (Method::PUT, notes))
    } else {
        (
            format!("{base}/issues/{}/comments", p.number),
            (Method::PATCH, format!("{base}/issues/comments")),
        )
    };
    if let Some(id) = &p.comment_id {
        return call(ctx, &c, update.0, &format!("{}/{id}", update.1), body)
            .await
            .map(drop);
    }
    let v = call(ctx, &c, Method::POST, &create, body).await?;
    ctx.db.exec(
        "UPDATE previews SET comment_id=?2 WHERE id=?1",
        [&p.id, &v["id"].to_string()],
    )?;
    Ok(())
}

// --- webhooks ---

#[derive(Debug, Clone, PartialEq)]
pub enum Hook {
    Push(Commit),
    PullRequest {
        number: i64,
        open: bool,
        title: String,
        fork: bool,
        commit: Commit,
    },
    Ignored(&'static str),
}

pub struct HookHeaders<'a> {
    pub github_event: Option<&'a str>,
    pub github_signature: Option<&'a str>,
    pub gitlab_event: Option<&'a str>,
    pub gitlab_token: Option<&'a str>,
}

/// Authenticates and interprets a webhook delivery. Returns `None` when authentication fails.
pub fn parse_hook(h: &HookHeaders, secret: &str, body: &[u8]) -> Option<Hook> {
    if let Some(event) = h.github_event {
        let given = hex::decode(h.github_signature?.strip_prefix("sha256=")?).ok()?;
        if !crypto::constant_eq(&given, &crypto::hmac_sha256(secret.as_bytes(), body)) {
            return None;
        }
        let v: Value = serde_json::from_slice(body).unwrap_or_default();
        return Some(github_hook(event, &v));
    }
    if !crypto::constant_eq(h.gitlab_token?.as_bytes(), secret.as_bytes()) {
        return None;
    }
    let v: Value = serde_json::from_slice(body).unwrap_or_default();
    Some(gitlab_hook(h.gitlab_event?, &v))
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}
fn first_line(v: &Value) -> String {
    v.as_str()
        .and_then(|s| s.lines().next())
        .unwrap_or_default()
        .to_string()
}

fn github_hook(event: &str, v: &Value) -> Hook {
    match event {
        "push" => {
            let Some(branch) = v["ref"]
                .as_str()
                .and_then(|r| r.strip_prefix("refs/heads/"))
            else {
                return Hook::Ignored("not a branch");
            };
            if v["deleted"] == true {
                return Hook::Ignored("branch deleted");
            }
            let c = &v["head_commit"];
            Hook::Push(Commit {
                sha: text(&v["after"]),
                message: first_line(&c["message"]),
                author: text(&c["author"]["name"]),
                branch: branch.into(),
            })
        }
        "pull_request" => {
            let open = match v["action"].as_str().unwrap_or_default() {
                "opened" | "reopened" | "synchronize" => true,
                "closed" => false,
                _ => return Hook::Ignored("no relevant change"),
            };
            let pr = &v["pull_request"];
            Hook::PullRequest {
                number: v["number"].as_i64().unwrap_or(0),
                open,
                title: text(&pr["title"]),
                fork: pr["head"]["repo"]["full_name"] != pr["base"]["repo"]["full_name"],
                commit: Commit {
                    sha: text(&pr["head"]["sha"]),
                    message: text(&pr["title"]),
                    author: text(&pr["user"]["login"]),
                    branch: text(&pr["head"]["ref"]),
                },
            }
        }
        _ => Hook::Ignored("event not used"),
    }
}

fn gitlab_hook(event: &str, v: &Value) -> Hook {
    match event {
        "Push Hook" => {
            let Some(branch) = v["ref"]
                .as_str()
                .and_then(|r| r.strip_prefix("refs/heads/"))
            else {
                return Hook::Ignored("not a branch");
            };
            let Some(sha) = v["checkout_sha"].as_str() else {
                return Hook::Ignored("branch deleted");
            };
            let c = v["commits"]
                .as_array()
                .and_then(|c| c.last())
                .cloned()
                .unwrap_or_default();
            Hook::Push(Commit {
                sha: sha.into(),
                message: first_line(&c["message"]),
                author: text(&c["author"]["name"]),
                branch: branch.into(),
            })
        }
        "Merge Request Hook" => {
            let a = &v["object_attributes"];
            let open = match a["action"].as_str().unwrap_or_default() {
                "open" | "reopen" => true,
                "update" if a["oldrev"].is_string() => true, // only when commits changed
                "close" | "merge" => false,
                _ => return Hook::Ignored("no relevant change"),
            };
            Hook::PullRequest {
                number: a["iid"].as_i64().unwrap_or(0),
                open,
                title: text(&a["title"]),
                fork: a["source_project_id"] != a["target_project_id"],
                commit: Commit {
                    sha: text(&a["last_commit"]["id"]),
                    message: first_line(&a["last_commit"]["message"]),
                    author: text(&a["last_commit"]["author"]["name"]),
                    branch: text(&a["source_branch"]),
                },
            }
        }
        _ => Hook::Ignored("event not used"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logins_are_left_out_of_addresses() {
        for (url, shown) in [
            (
                "https://me:tok@en@git.example/a/b",
                "https://git.example/a/b",
            ),
            ("https://git.example/a@b", "https://git.example/a@b"),
            ("git@git.example:a/b", "git@git.example:a/b"),
            ("ssh://git@git.example/a", "ssh://git@git.example/a"),
        ] {
            assert_eq!(without_login(url), shown);
        }
    }

    #[test]
    fn github_signature_is_enforced() {
        let body = br#"{"ref":"refs/heads/main","after":"abc","head_commit":{"message":"fix: x\n\nmore","author":{"name":"Ada"}}}"#;
        let sig = format!(
            "sha256={}",
            hex::encode(crypto::hmac_sha256(b"s3cret", body))
        );
        let h = |sig| HookHeaders {
            github_event: Some("push"),
            github_signature: sig,
            gitlab_event: None,
            gitlab_token: None,
        };
        let commit = Commit {
            sha: "abc".into(),
            message: "fix: x".into(),
            author: "Ada".into(),
            branch: "main".into(),
        };
        assert_eq!(
            parse_hook(&h(Some(&sig)), "s3cret", body),
            Some(Hook::Push(commit))
        );
        assert_eq!(parse_hook(&h(Some(&sig)), "other", body), None);
        assert_eq!(parse_hook(&h(None), "s3cret", body), None);
    }

    #[test]
    fn gitlab_merge_requests() {
        let body = br#"{"object_attributes":{"action":"open","iid":4,"title":"T","source_project_id":1,"target_project_id":2,"source_branch":"f","last_commit":{"id":"abc","message":"m","author":{"name":"A"}}}}"#;
        let h = |t| HookHeaders {
            github_event: None,
            github_signature: None,
            gitlab_event: Some("Merge Request Hook"),
            gitlab_token: t,
        };
        assert!(matches!(
            parse_hook(&h(Some("s")), "s", body),
            Some(Hook::PullRequest {
                number: 4,
                open: true,
                fork: true,
                ..
            })
        ));
        assert_eq!(parse_hook(&h(Some("x")), "s", body), None);
    }

    #[test]
    fn rejects_unsafe_input() {
        for bad in [
            "file:///etc",
            "ext::sh -c id",
            "--upload-pack=x",
            "https://a b",
        ] {
            assert!(validate_url(bad).is_err(), "{bad}");
        }
        assert!(
            valid_ref("feature/x")
                && !valid_ref("--exec=x")
                && !valid_ref("a..b")
                && !valid_ref("a b")
        );
        assert_eq!(
            origin("https://github.com/a/b.git"),
            Some("https://github.com")
        );
    }
}
