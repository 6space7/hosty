//! Setup, sessions, users and API tokens.
use super::*;
use crate::{crypto, totp, util};
use axum::extract::{ConnectInfo, Path};
use axum::Extension;
use serde::Deserialize;
use std::net::{IpAddr, SocketAddr};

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
        json!({ "needs_setup": users == 0, "version": crate::update::VERSION }),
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
        "INSERT INTO users (id, email, name, password_hash, role, created_at) SELECT ?1,?2,?3,?4,'admin',?5 WHERE NOT EXISTS (SELECT 1 FROM users)",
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
    /// From an authenticator app, or a recovery code
    #[serde(default)]
    code: String,
}

/// Who is signing in, for the limit on attempts. The forwarding header is believed only from
/// Hosty's own proxy and from this machine; anyone else could make up a new address per attempt.
async fn client_ip(ctx: &Ctx, peer: SocketAddr, headers: &HeaderMap) -> String {
    let peer = peer.ip().to_canonical();
    let forwarded = headers
        .get("x-forwarded-for")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.rsplit(',').next())
        .and_then(|v| v.trim().parse::<IpAddr>().ok());
    match forwarded {
        Some(ip) if peer.is_loopback() || is_proxy(ctx, peer).await => network_of(ip),
        _ => network_of(peer),
    }
}

/// Whether an address belongs to the proxy's container on this server.
async fn is_proxy(ctx: &Ctx, ip: IpAddr) -> bool {
    let docker = crate::docker::Docker::new(&ctx.cfg.docker_socket);
    let name = crate::proxy::container(ctx);
    let found = tokio::time::timeout(std::time::Duration::from_secs(3), docker.inspect(&name));
    let Ok(Ok(c)) = found.await else {
        return false;
    };
    let networks = c["NetworkSettings"]["Networks"].as_object();
    networks.into_iter().flat_map(|n| n.values()).any(|n| {
        ["IPAddress", "GlobalIPv6Address"]
            .iter()
            .any(|k| n[*k].as_str().and_then(|v| v.parse::<IpAddr>().ok()) == Some(ip))
    })
}

/// An IPv6 customer gets a whole /64, so all of it counts as one address.
fn network_of(ip: IpAddr) -> String {
    match ip.to_canonical() {
        IpAddr::V6(ip) if !ip.is_loopback() => {
            let s = ip.segments();
            format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3])
        }
        ip => ip.to_string(),
    }
}

/// Slows down guessing. Keys are addresses, and accounts whose password is already known to be right.
/// Counts the attempt before it is judged, so that many at once cannot slip through; forget it
/// with `cleared` when it turns out to be fine.
fn attempt(ctx: &Ctx, key: &str) -> ApiResult<()> {
    const FREE_ATTEMPTS: u32 = 5;
    let now = util::now();
    let mut all = ctx.login_failures.lock().unwrap();
    let entry = all.entry(key.into()).or_insert((0, 0));
    if entry.0 >= FREE_ATTEMPTS {
        let wait = (30_000i64 << (entry.0 - FREE_ATTEMPTS).min(5)) - (now - entry.1);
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
    *entry = (entry.0 + 1, now);
    Ok(())
}

fn cleared(ctx: &Ctx, key: &str) {
    ctx.login_failures.lock().unwrap().remove(key);
}

async fn verify(ctx: &Ctx, password: String, hash: String) -> ApiResult<bool> {
    if password.len() > 256 {
        return Ok(false);
    }
    let _permit = ctx.hashing.acquire().await.map_err(bad)?;
    Ok(
        tokio::task::spawn_blocking(move || crypto::verify_password(&password, &hash))
            .await
            .unwrap_or(false),
    )
}

/// Asks a signed-in user for their password again before something sensitive.
async fn confirm_password(ctx: &Ctx, user: &User, password: String) -> ApiResult<()> {
    let key = format!("password:{}", user.id);
    attempt(ctx, &key)?;
    if verify(ctx, password, user.password_hash.clone()).await? {
        cleared(ctx, &key);
        return Ok(());
    }
    Err(bad("The current password is not correct"))
}

pub async fn login(
    State(ctx): State<Ctx>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(b): Json<Login>,
) -> ApiResult<Response> {
    // Nobody should be able to sign a visitor in to an account of their choosing.
    if headers.contains_key(header::ORIGIN) && !same_origin(&headers) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Cross-site request refused".into(),
        ));
    }
    let ip = client_ip(&ctx, peer, &headers).await;
    attempt(&ctx, &ip)?;
    let user: Option<User> = ctx
        .db
        .one("SELECT * FROM users WHERE email=?1", [b.email.trim()])?;
    // Hash even for unknown addresses so timing does not reveal which accounts exist.
    const DUMMY: &str = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHRzb21lc2FsdA$Zm9vYmFyZm9vYmFyZm9vYmFyZm9vYmFyZm9vYmFyMTI";
    let stored = user
        .as_ref()
        .map_or(DUMMY.to_string(), |u| u.password_hash.clone());
    let valid = verify(&ctx, b.password, stored).await?;
    let Some(user) = user.filter(|_| valid) else {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "The email address or password is not correct".into(),
        ));
    };
    if user.totp_enc.is_some() {
        // Six digits could be guessed from many addresses at once, so this limit is per account.
        let key = format!("code:{}", user.id);
        let code = b.code.trim();
        let answer = |message: &str| {
            let body = json!({ "error": message, "two_factor": true });
            Ok((StatusCode::UNAUTHORIZED, Json(body)).into_response())
        };
        if code.is_empty() {
            return answer("Enter the code from your authenticator app");
        }
        attempt(&ctx, &key)?;
        if !totp::accept(&ctx, &user, code)? {
            return answer("The code is not correct");
        }
        cleared(&ctx, &key);
    }
    cleared(&ctx, &ip);
    session_response(&ctx, &headers, &user)
}

fn sign_out_elsewhere(ctx: &Ctx, user: &User, headers: &HeaderMap) -> ApiResult<()> {
    let current = cookie(headers).map(crypto::sha256_hex).unwrap_or_default();
    ctx.db.exec(
        "DELETE FROM sessions WHERE user_id=?1 AND token_hash<>?2",
        [&user.id, &current],
    )?;
    Ok(())
}

#[derive(Deserialize)]
pub struct Password {
    password: String,
}

pub async fn start_two_factor(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<Password>,
) -> ApiResult {
    confirm_password(&ctx, &auth.user, b.password).await?;
    if auth.user.totp_enc.is_some() {
        return Err(conflict("Two-factor sign-in is already on"));
    }
    let secret = totp::secret();
    ctx.db.exec(
        "UPDATE users SET totp_pending_enc=?2 WHERE id=?1",
        [&auth.user.id, &ctx.vault.seal(&secret)],
    )?;
    let uri = totp::uri(&secret, &auth.user.email);
    let (size, path) = totp::qr(&uri)?;
    Ok(Json(
        json!({ "secret": secret, "uri": uri, "qr": { "size": size, "path": path } }),
    ))
}

#[derive(Deserialize)]
pub struct Code {
    code: String,
}

pub async fn confirm_two_factor(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    headers: HeaderMap,
    Json(b): Json<Code>,
) -> ApiResult {
    let sealed: String = ctx
        .db
        .scalar(
            "SELECT totp_pending_enc FROM users WHERE id=?1",
            [&auth.user.id],
        )?
        .ok_or_else(|| conflict("Start again to get a new code"))?;
    let step = totp::check(&ctx.vault.unseal(&sealed)?, &b.code, util::now())
        .ok_or_else(|| bad("The code is not correct. Check that your phone's clock is right"))?;
    let codes: Vec<String> = (0..8)
        .map(|_| format!("{}-{}", util::random(5), util::random(5)))
        .collect();
    let hashes: Vec<String> = codes.iter().map(crypto::sha256_hex).collect();
    ctx.db.exec(
        "UPDATE users SET totp_enc=totp_pending_enc, totp_pending_enc=NULL, totp_step=?2, recovery_codes=?3 WHERE id=?1",
        rusqlite::params![auth.user.id, step, json!(hashes).to_string()],
    )?;
    sign_out_elsewhere(&ctx, &auth.user, &headers)?;
    ctx.activity(
        &auth.user.name,
        "user.two_factor",
        "Two-factor sign-in was turned on",
        None,
        None,
    );
    Ok(Json(json!({ "recovery_codes": codes })))
}

pub async fn disable_two_factor(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<Password>,
) -> ApiResult {
    confirm_password(&ctx, &auth.user, b.password).await?;
    clear_two_factor(&ctx, &auth.user.id)?;
    ctx.activity(
        &auth.user.name,
        "user.two_factor",
        "Two-factor sign-in was turned off",
        None,
        None,
    );
    ok()
}

fn clear_two_factor(ctx: &Ctx, id: &str) -> ApiResult<()> {
    ctx.db.exec(
        "UPDATE users SET totp_enc=NULL, totp_pending_enc=NULL, recovery_codes='[]' WHERE id=?1",
        [id],
    )?;
    Ok(())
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

pub async fn me(State(ctx): State<Ctx>, Extension(auth): Extension<Auth>) -> ApiResult {
    let mut v = json!(auth.user);
    v["teams"] = teams::roles(&ctx, &auth)?;
    Ok(Json(v))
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
        confirm_password(&ctx, &auth.user, b.current_password.unwrap_or_default()).await?;
        let hash = hash(&ctx, new).await?;
        ctx.db.exec(
            "UPDATE users SET password_hash=?2 WHERE id=?1",
            [&auth.user.id, &hash],
        )?;
        sign_out_elsewhere(&ctx, &auth.user, &headers)?;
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
        "INSERT INTO users (id, email, name, password_hash, role, created_at) VALUES (?1,?2,?3,?4,?5,?6)",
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
    /// Only `false` has an effect: for someone who lost their phone
    two_factor: Option<bool>,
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
    if b.two_factor == Some(false) {
        clear_two_factor(&ctx, &id)?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_grouped_by_owner() {
        let of = |s: &str| network_of(s.parse().unwrap());
        assert_eq!(of("203.0.113.9"), "203.0.113.9");
        assert_eq!(of("::ffff:203.0.113.9"), "203.0.113.9");
        assert_eq!(of("2001:db8:1:2:aaaa::1"), of("2001:db8:1:2:bbbb::2"));
        assert_ne!(of("2001:db8:1:2::1"), of("2001:db8:1:3::1"));
    }
}
