//! Setup, sessions, users and API tokens.
use super::*;
use crate::{crypto, util};
use axum::extract::{ConnectInfo, Path};
use axum::Extension;
use serde::Deserialize;
use std::net::SocketAddr;

const SESSION_DAYS: i64 = 30;

pub async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

pub async fn status(State(ctx): State<Ctx>) -> ApiResult {
    let users: i64 = ctx
        .db
        .scalar("SELECT count(*) FROM users", [])?
        .unwrap_or(0);
    Ok(Json(
        json!({ "needs_setup": users == 0, "version": env!("CARGO_PKG_VERSION") }),
    ))
}

fn check_email(email: &str) -> ApiResult<String> {
    let email = email.trim().to_lowercase();
    match email.split_once('@') {
        Some((a, b)) if !a.is_empty() && !b.is_empty() && !email.contains(char::is_whitespace) => {
            Ok(email)
        }
        _ => Err(bad("Enter a valid email address")),
    }
}

async fn hash(ctx: &Ctx, password: String) -> ApiResult<String> {
    if password.len() < 10 {
        return Err(bad("Use a password with at least 10 characters"));
    }
    if password.len() > 256 {
        return Err(bad("The password is too long"));
    }
    let _permit = ctx.hashing.acquire().await.map_err(bad)?;
    Ok(
        tokio::task::spawn_blocking(move || crypto::hash_password(&password))
            .await
            .map_err(bad)??,
    )
}

fn session_response(ctx: &Ctx, headers: &HeaderMap, user: &User) -> ApiResult<Response> {
    let token = util::random(40);
    let now = util::now();
    ctx.db.exec(
        "INSERT INTO sessions VALUES (?1,?2,?3,?4)",
        rusqlite::params![
            crypto::sha256_hex(&token),
            user.id,
            now,
            now + SESSION_DAYS * 86_400_000
        ],
    )?;
    let secure = if headers
        .get("x-forwarded-proto")
        .is_some_and(|p| p == "https")
    {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "hosty_session={token}; Path=/; HttpOnly; SameSite=Lax; Max-Age={}{secure}",
        SESSION_DAYS * 86_400
    );
    Ok(([(header::SET_COOKIE, cookie)], Json(json!(user))).into_response())
}

#[derive(Deserialize)]
pub struct Setup {
    token: String,
    email: String,
    name: String,
    password: String,
}

pub async fn setup(
    State(ctx): State<Ctx>,
    headers: HeaderMap,
    Json(b): Json<Setup>,
) -> ApiResult<Response> {
    let expected = ctx
        .db
        .setting("setup_token")
        .ok_or_else(|| conflict("Hosty is already set up"))?;
    if !crypto::constant_eq(b.token.trim().as_bytes(), expected.as_bytes()) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "The setup link is not valid. Run `hosty setup-url` on the server to print it again."
                .into(),
        ));
    }
    let email = check_email(&b.email)?;
    let hash = hash(&ctx, b.password).await?;
    let id = util::id("usr");
    let name = if b.name.trim().is_empty() {
        email.clone()
    } else {
        b.name.trim().to_string()
    };
    let created = ctx.db.exec(
        "INSERT INTO users SELECT ?1,?2,?3,?4,'admin',?5 WHERE NOT EXISTS (SELECT 1 FROM users)",
        rusqlite::params![id, email, name, hash, util::now()],
    )?;
    if created == 0 {
        return Err(conflict("Hosty is already set up"));
    }
    ctx.db
        .exec("DELETE FROM settings WHERE key='setup_token'", [])?;
    ctx.activity(&name, "instance.setup", "Hosty was set up", None, None);
    let user = ctx
        .db
        .one("SELECT * FROM users WHERE id=?1", [&id])?
        .ok_or_else(|| not_found("User"))?;
    session_response(&ctx, &headers, &user)
}

#[derive(Deserialize)]
pub struct Login {
    email: String,
    password: String,
}

/// The proxy sits on a private address, so only then is its forwarding header believed.
fn client_ip(peer: SocketAddr, headers: &HeaderMap) -> String {
    let private = match peer.ip() {
        std::net::IpAddr::V4(ip) => ip.is_private() || ip.is_loopback(),
        std::net::IpAddr::V6(ip) => ip.is_loopback(),
    };
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next());
    match forwarded {
        Some(ip) if private => ip.trim().to_string(),
        _ => peer.ip().to_string(),
    }
}

pub async fn login(
    State(ctx): State<Ctx>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(b): Json<Login>,
) -> ApiResult<Response> {
    const FREE_ATTEMPTS: u32 = 5;
    let ip = client_ip(peer, &headers);
    let (failures, at) = ctx
        .login_failures
        .lock()
        .unwrap()
        .get(&ip)
        .copied()
        .unwrap_or((0, 0));
    if failures >= FREE_ATTEMPTS {
        let wait = (30_000i64 << (failures - FREE_ATTEMPTS).min(5)) - (util::now() - at);
        if wait > 0 {
            return Err(ApiError(
                StatusCode::TOO_MANY_REQUESTS,
                format!(
                    "Too many attempts. Try again in {} seconds.",
                    wait / 1000 + 1
                ),
            ));
        }
    }
    let user: Option<User> = ctx
        .db
        .one("SELECT * FROM users WHERE email=?1", [b.email.trim()])?;
    // Hash even for unknown addresses so timing does not reveal which accounts exist.
    const DUMMY: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$Zm9vYmFyZm9vYmFyZm9vYmFyZm9vYmFyZm9vYmFyMTI";
    let stored = user
        .as_ref()
        .map_or(DUMMY.to_string(), |u| u.password_hash.clone());
    let valid = {
        let _permit = ctx.hashing.acquire().await.map_err(bad)?;
        tokio::task::spawn_blocking(move || crypto::verify_password(&b.password, &stored))
            .await
            .unwrap_or(false)
    };
    match user.filter(|_| valid) {
        Some(user) => {
            ctx.login_failures.lock().unwrap().remove(&ip);
            session_response(&ctx, &headers, &user)
        }
        None => {
            ctx.login_failures
                .lock()
                .unwrap()
                .insert(ip, (failures + 1, util::now()));
            Err(ApiError(
                StatusCode::UNAUTHORIZED,
                "The email address or password is not correct".into(),
            ))
        }
    }
}

pub async fn logout(State(ctx): State<Ctx>, headers: HeaderMap) -> ApiResult<Response> {
    if let Some(token) = cookie(&headers) {
        ctx.db.exec(
            "DELETE FROM sessions WHERE token_hash=?1",
            [crypto::sha256_hex(token)],
        )?;
    }
    Ok((
        [(
            header::SET_COOKIE,
            "hosty_session=; Path=/; HttpOnly; Max-Age=0",
        )],
        Json(json!({ "ok": true })),
    )
        .into_response())
}

pub async fn me(Extension(auth): Extension<Auth>) -> ApiResult {
    Ok(Json(json!(auth.user)))
}

#[derive(Deserialize)]
pub struct UpdateMe {
    name: Option<String>,
    current_password: Option<String>,
    new_password: Option<String>,
}

pub async fn update_me(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    headers: HeaderMap,
    Json(b): Json<UpdateMe>,
) -> ApiResult {
    if let Some(name) = b.name.filter(|n| !n.trim().is_empty()) {
        ctx.db.exec(
            "UPDATE users SET name=?2 WHERE id=?1",
            [&auth.user.id, name.trim()],
        )?;
    }
    if let Some(new) = b.new_password {
        if !crypto::verify_password(
            &b.current_password.unwrap_or_default(),
            &auth.user.password_hash,
        ) {
            return Err(bad("The current password is not correct"));
        }
        let hash = hash(&ctx, new).await?;
        ctx.db.exec(
            "UPDATE users SET password_hash=?2 WHERE id=?1",
            [&auth.user.id, &hash],
        )?;
        // Sign out everywhere else.
        let current = cookie(&headers).map(crypto::sha256_hex).unwrap_or_default();
        ctx.db.exec(
            "DELETE FROM sessions WHERE user_id=?1 AND token_hash<>?2",
            [&auth.user.id, &current],
        )?;
    }
    ok()
}

pub async fn tokens(State(ctx): State<Ctx>, Extension(auth): Extension<Auth>) -> ApiResult {
    let rows: Vec<Value> =
        ctx.db.all("SELECT id, name, scope, created_at, last_used_at FROM api_tokens WHERE user_id=?1 ORDER BY created_at DESC", [&auth.user.id])?;
    Ok(Json(json!(rows)))
}

#[derive(Deserialize)]
pub struct NewToken {
    name: String,
    #[serde(default)]
    scope: String,
}

pub async fn create_token(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<NewToken>,
) -> ApiResult {
    if b.name.trim().is_empty() {
        return Err(bad("Give the token a name"));
    }
    let scope = if b.scope == "read" { "read" } else { "write" };
    let (id, token) = (util::id("tok"), format!("hosty_{}", util::random(40)));
    ctx.db.exec(
        "INSERT INTO api_tokens (id, user_id, name, token_hash, scope, created_at) VALUES (?1,?2,?3,?4,?5,?6)",
        rusqlite::params![id, auth.user.id, b.name.trim(), crypto::sha256_hex(&token), scope, util::now()],
    )?;
    ctx.activity(
        &auth.user.name,
        "token.created",
        &format!("API token {} was created", b.name.trim()),
        None,
        None,
    );
    Ok(Json(json!({ "id": id, "token": token })))
}

pub async fn delete_token(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    match ctx.db.exec(
        "DELETE FROM api_tokens WHERE id=?1 AND user_id=?2",
        [&id, &auth.user.id],
    )? {
        0 => Err(not_found("Token")),
        _ => ok(),
    }
}

pub async fn users(State(ctx): State<Ctx>) -> ApiResult {
    Ok(Json(json!(ctx.db.all::<User>(
        "SELECT * FROM users ORDER BY created_at",
        []
    )?)))
}

#[derive(Deserialize)]
pub struct NewUser {
    email: String,
    #[serde(default)]
    name: String,
    password: String,
    role: String,
}

fn check_role(role: &str) -> ApiResult<()> {
    if ["admin", "member", "viewer"].contains(&role) {
        Ok(())
    } else {
        Err(bad("Choose admin, member or viewer"))
    }
}

pub async fn create_user(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<NewUser>,
) -> ApiResult {
    let email = check_email(&b.email)?;
    check_role(&b.role)?;
    if ctx
        .db
        .scalar::<i64>("SELECT 1 FROM users WHERE email=?1", [&email])?
        .is_some()
    {
        return Err(conflict(
            "Someone with this email address already has an account",
        ));
    }
    let hash = hash(&ctx, b.password).await?;
    let id = util::id("usr");
    let name = if b.name.trim().is_empty() {
        email.clone()
    } else {
        b.name.trim().into()
    };
    ctx.db.exec(
        "INSERT INTO users VALUES (?1,?2,?3,?4,?5,?6)",
        rusqlite::params![id, email, name, hash, b.role, util::now()],
    )?;
    ctx.activity(
        &auth.user.name,
        "user.created",
        &format!("{name} was added as {}", b.role),
        None,
        None,
    );
    Ok(Json(json!({ "id": id })))
}

#[derive(Deserialize)]
pub struct UpdateUser {
    role: Option<String>,
    password: Option<String>,
}

fn keeps_an_admin(ctx: &Ctx, id: &str) -> ApiResult<()> {
    match ctx.db.scalar::<i64>(
        "SELECT count(*) FROM users WHERE role='admin' AND id<>?1",
        [id],
    )? {
        Some(n) if n > 0 => Ok(()),
        _ => Err(conflict("Hosty needs at least one administrator")),
    }
}

pub async fn update_user(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Json(b): Json<UpdateUser>,
) -> ApiResult {
    if let Some(role) = b.role {
        check_role(&role)?;
        if role != "admin" {
            keeps_an_admin(&ctx, &id)?;
        }
        ctx.db
            .exec("UPDATE users SET role=?2 WHERE id=?1", [&id, &role])?;
    }
    if let Some(password) = b.password {
        let hash = hash(&ctx, password).await?;
        ctx.db.exec(
            "UPDATE users SET password_hash=?2 WHERE id=?1",
            [&id, &hash],
        )?;
        ctx.db
            .exec("DELETE FROM sessions WHERE user_id=?1", [&id])?;
    }
    ok()
}

pub async fn delete_user(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Path(id): Path<String>,
) -> ApiResult {
    keeps_an_admin(&ctx, &id)?;
    if ctx.db.exec("DELETE FROM users WHERE id=?1", [&id])? == 0 {
        return Err(not_found("User"));
    }
    ctx.activity(
        &auth.user.name,
        "user.removed",
        "A user was removed",
        None,
        None,
    );
    ok()
}
