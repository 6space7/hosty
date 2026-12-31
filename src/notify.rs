//! Tells people when something needs them: by email, chat or webhook. Messages go through the
//! persistent job queue, on a lane of their own, so they survive restarts and never wait for builds.
use crate::{
    app::{App, Ctx},
    crypto, jobs, util,
};
use anyhow::{anyhow, bail, Context, Result};
use lettre::{
    message::Mailbox,
    transport::smtp::{
        authentication::Credentials,
        client::{Tls, TlsParameters},
    },
    AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

/// What a channel can subscribe to, with whether new channels do.
pub const EVENTS: &[(&str, bool, &str)] = &[
    ("deploy_failed", true, "A deployment failed"),
    ("deploy_ready", false, "A deployment succeeded"),
    ("down", true, "A service or server is down, or back up"),
    ("backup_failed", true, "A backup or restore failed"),
    ("task_failed", true, "A scheduled command failed"),
    (
        "usage",
        true,
        "A disk is nearly full, or a service is close to its memory limit",
    ),
];

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Note {
    pub event: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    pub url: String,
    /// The service or server this is about
    pub subject: String,
    pub at: i64,
    /// Good news, for colours
    pub good: bool,
}

#[derive(Serialize, Deserialize)]
struct Payload {
    channel: String,
    note: Note,
}

#[derive(Deserialize)]
pub struct Channel {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub config_enc: String,
    pub events: String,
    pub enabled: i64,
    pub last_sent_at: Option<i64>,
    pub last_error: Option<String>,
}

#[derive(Deserialize, Serialize, Default, Debug)]
#[serde(default)]
pub struct Config {
    /// Slack, Discord and generic webhooks
    pub url: String,
    /// Signs generic webhooks
    pub secret: String,
    /// Telegram
    pub token: String,
    pub chat: String,
    /// Email
    pub host: String,
    pub port: u16,
    pub security: String,
    pub username: String,
    pub password: String,
    pub from: String,
    pub to: String,
}

impl Config {
    pub fn check(&self, kind: &str) -> Result<()> {
        let web = |hosts: &[&str]| {
            let url = reqwest::Url::parse(&self.url).map_err(|_| anyhow!("Enter a web address"))?;
            if !matches!(url.scheme(), "https" | "http") {
                bail!("The address must start with https://");
            }
            if !hosts.is_empty() && !hosts.contains(&url.host_str().unwrap_or_default()) {
                bail!("This is not a webhook address of that service");
            }
            Ok(())
        };
        match kind {
            "email" => {
                if self.host.is_empty() {
                    bail!("Enter the mail server");
                }
                if self.port == 0 {
                    bail!("Enter the mail server's port");
                }
                if !["tls", "starttls", "none"].contains(&self.security.as_str()) {
                    bail!("Choose how the connection is encrypted");
                }
                mailbox(&self.from)?;
                self.recipients().map(drop)
            }
            // Mattermost and others speak Slack's format from their own addresses.
            "slack" => web(&[]),
            "discord" => web(&[
                "discord.com",
                "discordapp.com",
                "ptb.discord.com",
                "canary.discord.com",
            ]),
            "webhook" => web(&[]),
            "telegram" => {
                let shape = |c: char| c.is_ascii_alphanumeric() || ":-_".contains(c);
                if !self.token.contains(':') || !self.token.chars().all(shape) {
                    bail!("Enter the token @BotFather gave you");
                }
                if self.chat.is_empty() {
                    bail!("Enter the chat to write to");
                }
                Ok(())
            }
            _ => bail!("Choose email, Slack, Discord, Telegram or a webhook"),
        }
    }

    fn recipients(&self) -> Result<Vec<Mailbox>> {
        let list = self
            .to
            .split(',')
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(mailbox)
            .collect::<Result<Vec<_>>>()?;
        if list.is_empty() {
            bail!("Enter at least one recipient");
        }
        Ok(list)
    }

    /// Where messages go, without anything secret.
    pub fn target(&self, kind: &str) -> String {
        match kind {
            "email" => self.to.clone(),
            "telegram" => format!("Chat {}", self.chat),
            _ => reqwest::Url::parse(&self.url)
                .ok()
                .and_then(|u| u.host_str().map(String::from))
                .unwrap_or_default(),
        }
    }
}

fn mailbox(address: &str) -> Result<Mailbox> {
    address
        .trim()
        .parse()
        .map_err(|_| anyhow!("“{address}” is not an email address"))
}

/// Turns an entry of the activity log into a message, when it is one people subscribe to.
pub fn from_activity(app: &App, action: &str, message: &str, project: &str, service: &str) {
    let (event, good) = match action {
        "deployment.failed" => ("deploy_failed", false),
        "deployment.ready" => ("deploy_ready", true),
        "service.crashed" => ("down", false),
        "service.recovered" => ("down", true),
        "backup.failed" | "backup.restore_failed" => ("backup_failed", false),
        "task.failed" => ("task_failed", false),
        "service.memory_high" => ("usage", false),
        "service.memory_ok" => ("usage", true),
        _ => return,
    };
    let newest = |sql: &str| app.db.scalar::<String>(sql, [service]).ok().flatten();
    let detail = match action {
        "deployment.failed" => newest("SELECT error FROM deployments WHERE service_id=?1 AND status='failed' ORDER BY finished_at DESC LIMIT 1"),
        "deployment.ready" => newest("SELECT commit_message FROM deployments WHERE service_id=?1 AND status='ready' ORDER BY finished_at DESC LIMIT 1"),
        "backup.failed" => newest("SELECT error FROM backups WHERE service_id=?1 AND status='failed' ORDER BY finished_at DESC LIMIT 1"),
        "service.memory_high" => Some("When it reaches the limit, it is stopped and started again. Raise the limit under Settings, or look for a leak under Metrics.".into()),
        _ => None,
    };
    let name: Option<String> = app
        .db
        .scalar("SELECT name FROM projects WHERE id=?1", [project])
        .ok()
        .flatten();
    send(
        app,
        Note {
            event: event.into(),
            title: match name {
                Some(name) => format!("{message} ({name})"),
                None => message.into(),
            },
            detail: detail.unwrap_or_default().chars().take(800).collect(),
            url: service_url(app, project, service),
            subject: service.into(),
            at: util::now(),
            good,
        },
    );
}

fn service_url(app: &App, project: &str, service: &str) -> String {
    let slugs: Option<Value> = app
        .db
        .one(
            "SELECT p.slug AS project, s.slug AS service FROM services s JOIN projects p ON p.id=s.project_id WHERE s.id=?1 AND p.id=?2",
            [service, project],
        )
        .ok()
        .flatten();
    let base = app.dashboard_url();
    match slugs {
        Some(s) => format!(
            "{base}/p/{}/s/{}",
            s["project"].as_str().unwrap_or_default(),
            s["service"].as_str().unwrap_or_default()
        ),
        None => base,
    }
}

/// Queues a message for every channel that wants it.
pub fn send(app: &App, note: Note) {
    if let Err(e) = queue(app, &note) {
        tracing::warn!("could not queue a notification: {e:#}");
    }
}

fn queue(app: &App, note: &Note) -> Result<()> {
    let channels: Vec<Channel> = app
        .db
        .all("SELECT * FROM notification_channels WHERE enabled=1", [])?;
    let now = util::now();
    // Something that is back by then is not worth waking anyone for. Longer than the monitor waits
    // before it calls a service recovered.
    let patience = 4_000 * app.cfg.monitor_interval.max(2) as i64;
    for c in channels {
        let wanted: Vec<String> = serde_json::from_str(&c.events)?;
        if !wanted.contains(&note.event) {
            continue;
        }
        let mut run_at = now;
        if note.event == "down" {
            // CASE, because only these jobs have a JSON payload and AND does not promise an order.
            let pending = "CASE WHEN kind='notify' THEN json_extract(payload,'$.channel')=?1 AND json_extract(payload,'$.note.subject')=?2 AND json_extract(payload,'$.note.event')='down' AND json_extract(payload,'$.note.good')=0 END";
            if note.good {
                let sql = format!("DELETE FROM jobs WHERE status='queued' AND attempts=0 AND run_at>?3 AND {pending}");
                let taken_back = app
                    .db
                    .exec(&sql, rusqlite::params![c.id, note.subject, now])?;
                if taken_back > 0 {
                    continue; // nobody was told it was down
                }
            } else {
                run_at = now + patience;
                // A service that keeps crashing is one message every quarter of an hour.
                let sql = format!("SELECT 1 FROM jobs WHERE created_at>?3 AND {pending}");
                if app
                    .db
                    .scalar::<i64>(&sql, rusqlite::params![c.id, note.subject, now - 900_000])?
                    .is_some()
                {
                    continue;
                }
            }
        }
        let payload = json!(Payload {
            channel: c.id.clone(),
            note: note.clone()
        });
        jobs::enqueue_at(app, "notify", &payload.to_string(), &c.id, 5, run_at)?;
    }
    Ok(())
}

/// Delivers a queued message.
pub async fn run(ctx: &Ctx, payload: &str) -> Result<()> {
    let p: Payload = serde_json::from_str(payload)?;
    let Some(c) = channel(ctx, &p.channel)?.filter(|c| c.enabled == 1) else {
        return Ok(()); // removed or paused meanwhile
    };
    deliver(ctx, &c, &p.note).await
}

pub fn channel(ctx: &Ctx, id: &str) -> Result<Option<Channel>> {
    ctx.db
        .one("SELECT * FROM notification_channels WHERE id=?1", [id])
}

pub async fn deliver(ctx: &Ctx, c: &Channel, note: &Note) -> Result<()> {
    let config: Config = serde_json::from_str(&ctx.vault.unseal(&c.config_enc)?)?;
    let result = tokio::time::timeout(
        Duration::from_secs(30),
        transmit(ctx, &c.kind, &config, note),
    )
    .await
    .unwrap_or_else(|_| Err(anyhow!("No answer within 30 seconds")));
    let error = result.as_ref().err().map(|e| format!("{e:#}"));
    ctx.db.exec(
        "UPDATE notification_channels SET last_error=?2, last_sent_at=CASE WHEN ?2 IS NULL THEN ?3 ELSE last_sent_at END WHERE id=?1",
        rusqlite::params![c.id, error, util::now()],
    )?;
    ctx.emit("notification", None, None, None);
    result
}

async fn transmit(ctx: &Ctx, kind: &str, c: &Config, n: &Note) -> Result<()> {
    let plain = [n.title.as_str(), n.detail.as_str(), n.url.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let (url, body) = match kind {
        "email" => return mail(c, n, plain).await,
        "slack" => {
            // Commit messages and errors are other people's text; keep them from pinging a channel.
            let safe = |s: &str| {
                s.replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('>', "&gt;")
            };
            let mut text = format!("*{}*", safe(&n.title));
            if !n.detail.is_empty() {
                text += &format!("\n```{}```", safe(&n.detail).replace("```", "'''"));
            }
            (
                c.url.clone(),
                json!({ "text": format!("{text}\n<{}|Open in Hosty>", n.url) }),
            )
        }
        "discord" => (
            c.url.clone(),
            json!({
                "username": "Hosty",
                "allowed_mentions": { "parse": [] },
                "embeds": [{ "title": n.title.chars().take(250).collect::<String>(), "description": n.detail, "url": n.url, "color": if n.good { 0x2fbf60 } else { 0xe5484d } }]
            }),
        ),
        "telegram" => (
            format!("https://api.telegram.org/bot{}/sendMessage", c.token),
            json!({ "chat_id": c.chat, "text": plain, "disable_web_page_preview": true }),
        ),
        _ => (c.url.clone(), json!(n)),
    };
    let body = body.to_string();
    let mut req = ctx
        .http
        .post(url)
        .timeout(Duration::from_secs(20))
        .header("Content-Type", "application/json");
    if kind == "webhook" && !c.secret.is_empty() {
        let signature = hex::encode(crypto::hmac_sha256(c.secret.as_bytes(), body.as_bytes()));
        req = req.header("X-Hosty-Signature-256", format!("sha256={signature}"));
    }
    // Addresses contain secrets, so they must not end up in the error.
    let res = req
        .body(body)
        .send()
        .await
        .map_err(|e| anyhow!("Could not reach it: {}", e.without_url()))?;
    if !res.status().is_success() {
        let status = res.status();
        let text: String = res
            .text()
            .await
            .unwrap_or_default()
            .chars()
            .take(200)
            .collect();
        bail!("Answered {status} {text}");
    }
    Ok(())
}

async fn mail(c: &Config, n: &Note, body: String) -> Result<()> {
    let mut message = Message::builder()
        .from(mailbox(&c.from)?)
        .subject(format!("[Hosty] {}", n.title.replace(['\r', '\n'], " ")));
    for to in c.recipients()? {
        message = message.to(to);
    }
    let message = message.body(body)?;
    let tls = || TlsParameters::new(c.host.clone()).context("preparing encryption");
    let tls = match c.security.as_str() {
        "tls" => Tls::Wrapper(tls()?),
        "starttls" => Tls::Required(tls()?),
        _ => Tls::None,
    };
    let mut server = AsyncSmtpTransport::<Tokio1Executor>::builder_dangerous(&c.host)
        .port(c.port)
        .tls(tls)
        .timeout(Some(Duration::from_secs(15)));
    if !c.username.is_empty() {
        server = server.credentials(Credentials::new(c.username.clone(), c.password.clone()));
    }
    server.build().send(message).await.map_err(|e| {
        let mut text = e.to_string();
        let mut cause = std::error::Error::source(&e);
        while let Some(c) = cause {
            let more = c.to_string();
            if !text.contains(&more) {
                text += &format!(": {more}");
            }
            cause = c.source();
        }
        anyhow!("The mail server refused: {text}")
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configurations_are_checked() {
        let c = |v: Value| serde_json::from_value::<Config>(v).unwrap();
        let mail = c(
            json!({ "host": "m.example.com", "port": 465, "security": "tls", "from": "Hosty <h@example.com>", "to": "a@example.com, b@example.com" }),
        );
        assert!(mail.check("email").is_ok());
        assert_eq!(mail.recipients().unwrap().len(), 2);
        assert!(c(
            json!({ "host": "m", "port": 25, "security": "tls", "from": "x", "to": "a@b.co" })
        )
        .check("email")
        .is_err());
        assert!(c(json!({ "url": "https://discord.com/api/webhooks/1/x" }))
            .check("discord")
            .is_ok());
        assert!(c(json!({ "url": "https://example.com/x" }))
            .check("discord")
            .is_err());
        assert!(c(json!({ "url": "file:///etc/passwd" }))
            .check("webhook")
            .is_err());
        assert!(c(json!({ "token": "1:a/../b", "chat": "1" }))
            .check("telegram")
            .is_err());
        assert!(c(json!({})).check("pigeon").is_err());
    }
}
