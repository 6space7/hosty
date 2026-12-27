//! Notification channels.
use super::*;
use crate::notify::{self, Channel, Config, Note, EVENTS};
use axum::extract::Path;
use serde::Deserialize;

fn view(ctx: &Ctx, c: &Channel) -> Value {
    let config: Config = ctx
        .vault
        .unseal(&c.config_enc)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    json!({
        "id": c.id, "kind": c.kind, "name": c.name, "target": config.target(&c.kind),
        "events": serde_json::from_str::<Value>(&c.events).unwrap_or_default(),
        "enabled": c.enabled == 1, "last_sent_at": c.last_sent_at, "last_error": c.last_error,
    })
}

fn find(ctx: &Ctx, id: &str) -> ApiResult<Channel> {
    notify::channel(ctx, id)?.ok_or_else(|| not_found("Channel"))
}

pub async fn list(State(ctx): State<Ctx>) -> ApiResult {
    let all: Vec<Channel> = ctx.db.all(
        "SELECT * FROM notification_channels ORDER BY created_at",
        [],
    )?;
    let events: Vec<Value> = EVENTS
        .iter()
        .map(|(id, default, label)| json!({ "id": id, "default": default, "label": label }))
        .collect();
    Ok(Json(
        json!({ "events": events, "channels": all.iter().map(|c| view(&ctx, c)).collect::<Vec<_>>() }),
    ))
}

#[derive(Deserialize)]
pub struct ChannelBody {
    kind: String,
    #[serde(default)]
    name: String,
    config: Config,
    events: Option<Vec<String>>,
}

fn check_events(events: &[String]) -> ApiResult<String> {
    if events
        .iter()
        .any(|e| !EVENTS.iter().any(|(id, ..)| id == e))
    {
        return Err(bad("Unknown event"));
    }
    Ok(json!(events).to_string())
}

pub async fn create(State(ctx): State<Ctx>, Json(b): Json<ChannelBody>) -> ApiResult {
    b.config.check(&b.kind).map_err(invalid)?;
    let events = b.events.unwrap_or_else(|| {
        EVENTS
            .iter()
            .filter(|(_, default, _)| *default)
            .map(|(id, ..)| id.to_string())
            .collect()
    });
    let name = match b.name.trim() {
        "" => match b.kind.as_str() {
            "email" => "Email",
            "slack" => "Slack",
            "discord" => "Discord",
            "telegram" => "Telegram",
            _ => "Webhook",
        },
        name => name,
    };
    let id = util::id("ntf");
    ctx.db.exec(
        "INSERT INTO notification_channels (id, kind, name, config_enc, events, created_at) VALUES (?1,?2,?3,?4,?5,?6)",
        rusqlite::params![id, b.kind, name, ctx.vault.seal(&json!(b.config).to_string()), check_events(&events)?, util::now()],
    )?;
    Ok(Json(view(&ctx, &find(&ctx, &id)?)))
}

#[derive(Deserialize)]
pub struct ChannelUpdate {
    enabled: Option<bool>,
    events: Option<Vec<String>>,
}

pub async fn update(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Json(b): Json<ChannelUpdate>,
) -> ApiResult {
    find(&ctx, &id)?;
    let events = b.events.as_deref().map(check_events).transpose()?;
    ctx.db.exec(
        "UPDATE notification_channels SET enabled=coalesce(?2,enabled), events=coalesce(?3,events) WHERE id=?1",
        rusqlite::params![id, b.enabled, events],
    )?;
    Ok(Json(view(&ctx, &find(&ctx, &id)?)))
}

pub async fn remove(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    find(&ctx, &id)?;
    ctx.db
        .exec("DELETE FROM notification_channels WHERE id=?1", [&id])?;
    ok()
}

/// Sends a message right away and reports what went wrong.
pub async fn test(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let c = find(&ctx, &id)?;
    let note = Note {
        event: "test".into(),
        title: "This is a test from Hosty".into(),
        detail: "Notifications work.".into(),
        url: ctx.dashboard_url(),
        subject: String::new(),
        at: util::now(),
        good: true,
    };
    notify::deliver(&ctx, &c, &note).await.map_err(invalid)?;
    ok()
}
