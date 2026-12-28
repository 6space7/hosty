//! Versions of Hosty itself.
use super::*;
use crate::update;
use axum::Extension;

fn view(ctx: &Ctx) -> ApiResult {
    let known = ctx.update.lock().unwrap().clone();
    let channel = update::channel(ctx);
    // What was found on another channel says nothing about this one.
    let latest = known.latest.filter(|_| known.channel == channel);
    let busy: i64 = ctx
        .db
        .scalar(
            "SELECT count(*) FROM deployments WHERE finished_at IS NULL",
            [],
        )?
        .unwrap_or(0);
    let status =
        update::status().map(|(state, message)| json!({ "state": state, "message": message }));
    Ok(Json(json!({
        "version": update::VERSION,
        "build": update::build(),
        "channel": channel,
        "channels": update::CHANNELS,
        "automatic": update::automatic(ctx),
        "available": update::newer(latest.as_ref()).is_some(),
        "latest": latest,
        "checked_at": known.checked_at.filter(|_| known.channel == channel),
        "error": known.error.filter(|_| known.channel == channel),
        "can_apply": update::can_apply(),
        "busy": busy,
        "status": status,
    })))
}

pub async fn get(State(ctx): State<Ctx>) -> ApiResult {
    if ctx.update.lock().unwrap().channel != update::channel(&ctx) {
        update::check(&ctx).await;
    }
    view(&ctx)
}

pub async fn check(State(ctx): State<Ctx>) -> ApiResult {
    update::check(&ctx).await;
    view(&ctx)
}

pub async fn configure(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<Value>,
) -> ApiResult {
    if let Some(channel) = b["channel"].as_str() {
        if !update::CHANNELS.contains(&channel) {
            return Err(bad("Choose stable, beta or edge"));
        }
        if channel != update::channel(&ctx) {
            ctx.db.set_setting("update_channel", channel)?;
            ctx.activity(
                &auth.user.name,
                "system.channel",
                &format!("Switched updates to the {channel} channel"),
                None,
                None,
            );
        }
    }
    if let Some(on) = b["automatic"].as_bool() {
        ctx.db
            .set_setting("update_auto", if on { "1" } else { "0" })?;
    }
    update::check(&ctx).await;
    view(&ctx)
}

pub async fn apply(State(ctx): State<Ctx>, Extension(auth): Extension<Auth>) -> ApiResult {
    // Look again: the button may have been on screen for a while.
    let known = update::check(&ctx).await;
    let Some(release) = update::newer(known.latest.as_ref()) else {
        return Err(conflict(known.error.unwrap_or_else(|| {
            "This is already the newest version of its channel".into()
        })));
    };
    if !update::can_apply() {
        return Err(conflict(
            "This server was not set up to update itself. Run the install command again instead.",
        ));
    }
    let busy: i64 = ctx
        .db
        .scalar(
            "SELECT count(*) FROM deployments WHERE finished_at IS NULL",
            [],
        )?
        .unwrap_or(0);
    if busy > 0 {
        return Err(conflict(
            "A deployment is running. Update once it has finished.",
        ));
    }
    ctx.activity(
        &auth.user.name,
        "system.update",
        &format!("Started the update to {}", release.version),
        None,
        None,
    );
    update::request(&ctx)
        .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    view(&ctx)
}
