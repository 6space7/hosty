//! Teams: who sees which projects, and what they may do there.
//!
//! Handlers know nothing about teams. `guard` resolves every path that belongs to a project,
//! hides it from people outside the project's team, and gives members the role they have there.
use super::*;
use axum::extract::Path;
use axum::Extension;
use serde::Deserialize;

/// How to find the project behind the first two parts of a path.
fn lookup(area: &str) -> Option<&'static str> {
    Some(match area {
        "projects" => "SELECT id, team_id FROM projects WHERE id=?1 OR slug=?1",
        "services" => "SELECT p.id, p.team_id FROM projects p JOIN services s ON s.project_id=p.id WHERE s.id=?1",
        "metrics" => "SELECT p.id, p.team_id FROM projects p WHERE p.id=?1 OR p.id=(SELECT project_id FROM services WHERE id=?1) UNION ALL SELECT id, NULL FROM servers WHERE id=?1",
        "deployments" => "SELECT p.id, p.team_id FROM projects p JOIN services s ON s.project_id=p.id JOIN deployments x ON x.service_id=s.id WHERE x.id=?1",
        "previews" => "SELECT p.id, p.team_id FROM projects p JOIN services s ON s.project_id=p.id JOIN previews x ON x.service_id=s.id WHERE x.id=?1",
        "domains" => "SELECT p.id, p.team_id FROM projects p JOIN services s ON s.project_id=p.id JOIN domains x ON x.service_id=s.id WHERE x.id=?1",
        "volumes" => "SELECT p.id, p.team_id FROM projects p JOIN services s ON s.project_id=p.id JOIN volumes x ON x.service_id=s.id WHERE x.id=?1",
        "backups" => "SELECT p.id, p.team_id FROM projects p JOIN services s ON s.project_id=p.id JOIN backups x ON x.service_id=s.id WHERE x.id=?1",
        "tasks" => "SELECT p.id, p.team_id FROM projects p JOIN services s ON s.project_id=p.id JOIN tasks x ON x.service_id=s.id WHERE x.id=?1",
        _ => return None,
    })
}

/// Whether a route is about one project. Used to prove that every new route was considered.
#[cfg(test)]
pub fn covers(path: &str) -> bool {
    let mut parts = path.trim_start_matches('/').split('/');
    let area = parts.next().unwrap_or_default();
    parts.next().is_some() && lookup(area).is_some()
}

/// Adjusts the caller's role to the project a request is about. Answers like a missing object
/// when they may not see it, so ids cannot be probed.
pub fn scope(ctx: &Ctx, auth: &mut Auth, path: &str) -> ApiResult<()> {
    if auth.level() == Access::Admin {
        return Ok(());
    }
    let path = path.strip_prefix("/api/v1").unwrap_or(path);
    let mut parts = path.trim_start_matches('/').split('/');
    let (Some(sql), Some(id)) = (parts.next().and_then(lookup), parts.next()) else {
        return Ok(());
    };
    let hidden = || ApiError(StatusCode::NOT_FOUND, "Not found".into());
    // Ids need no escaping, so one that is escaped finds nothing here and goes no further.
    let project: Value = ctx.db.one(sql, [id])?.ok_or_else(hidden)?;
    if let Some(team) = project["team_id"].as_str() {
        auth.user.role = ctx
            .db
            .scalar(
                "SELECT role FROM team_members WHERE team_id=?1 AND user_id=?2",
                [team, &auth.user.id],
            )?
            .ok_or_else(hidden)?;
    }
    Ok(())
}

/// Projects the caller may not see, as a JSON array for `json_each`.
pub fn hidden(ctx: &Ctx, auth: &Auth) -> ApiResult<Vec<String>> {
    if auth.level() == Access::Admin {
        return Ok(Vec::new());
    }
    let rows: Vec<Value> = ctx.db.all(
        "SELECT id FROM projects WHERE team_id IS NOT NULL AND team_id NOT IN (SELECT team_id FROM team_members WHERE user_id=?1)",
        [&auth.user.id],
    )?;
    Ok(rows
        .iter()
        .filter_map(|r| r["id"].as_str().map(String::from))
        .collect())
}

/// The caller's role in each team, for the dashboard.
pub fn roles(ctx: &Ctx, auth: &Auth) -> ApiResult<Value> {
    let rows: Vec<Value> = ctx.db.all(
        "SELECT t.id, t.name, m.role FROM team_members m JOIN teams t ON t.id=m.team_id WHERE m.user_id=?1 ORDER BY t.name",
        [&auth.user.id],
    )?;
    Ok(rows.into())
}

/// The team a project may be put into: any for administrators, their own for others.
pub fn choose(ctx: &Ctx, auth: &Auth, team: &str) -> ApiResult<Option<String>> {
    if team.is_empty() {
        return Ok(None);
    }
    let known: Option<i64> = if auth.level() == Access::Admin {
        ctx.db.scalar("SELECT 1 FROM teams WHERE id=?1", [team])?
    } else {
        ctx.db.scalar(
            "SELECT 1 FROM team_members WHERE team_id=?1 AND user_id=?2 AND role='member'",
            [team, &auth.user.id],
        )?
    };
    known
        .map(|_| Some(team.to_string()))
        .ok_or_else(|| not_found("Team"))
}

fn view(ctx: &Ctx, id: &str) -> ApiResult<Value> {
    let mut v: Value = ctx
        .db
        .one("SELECT t.*, (SELECT count(*) FROM projects WHERE team_id=t.id) AS projects FROM teams t WHERE t.id=?1", [id])?
        .ok_or_else(|| not_found("Team"))?;
    v["members"] = ctx
        .db
        .all::<Value>("SELECT m.user_id, m.role, u.name, u.email FROM team_members m JOIN users u ON u.id=m.user_id WHERE m.team_id=?1 ORDER BY u.name", [id])?
        .into();
    Ok(v)
}

pub async fn list(State(ctx): State<Ctx>) -> ApiResult {
    let ids: Vec<Value> = ctx.db.all("SELECT id FROM teams ORDER BY name", [])?;
    Ok(Json(
        ids.iter()
            .map(|r| view(&ctx, r["id"].as_str().unwrap_or_default()))
            .collect::<ApiResult<Vec<_>>>()?
            .into(),
    ))
}

#[derive(Deserialize)]
pub struct TeamBody {
    name: String,
}

fn check_name(ctx: &Ctx, name: &str, except: &str) -> ApiResult<String> {
    let name = name.trim();
    if name.is_empty() {
        return Err(bad("Give the team a name"));
    }
    let taken = ctx.db.scalar::<i64>(
        "SELECT 1 FROM teams WHERE name=?1 AND id<>?2",
        [name, except],
    )?;
    if taken.is_some() {
        return Err(conflict("There is already a team with this name"));
    }
    Ok(name.into())
}

pub async fn create(
    State(ctx): State<Ctx>,
    Extension(auth): Extension<Auth>,
    Json(b): Json<TeamBody>,
) -> ApiResult {
    let name = check_name(&ctx, &b.name, "")?;
    let id = util::id("team");
    ctx.db.exec(
        "INSERT INTO teams (id, name, created_at) VALUES (?1,?2,?3)",
        rusqlite::params![id, name, util::now()],
    )?;
    ctx.activity(
        &auth.user.name,
        "team.created",
        &format!("Team {name} was created"),
        None,
        None,
    );
    Ok(Json(view(&ctx, &id)?))
}

pub async fn rename(
    State(ctx): State<Ctx>,
    Path(id): Path<String>,
    Json(b): Json<TeamBody>,
) -> ApiResult {
    view(&ctx, &id)?;
    let name = check_name(&ctx, &b.name, &id)?;
    ctx.db
        .exec("UPDATE teams SET name=?2 WHERE id=?1", [&id, &name])?;
    Ok(Json(view(&ctx, &id)?))
}

pub async fn remove(State(ctx): State<Ctx>, Path(id): Path<String>) -> ApiResult {
    let projects = view(&ctx, &id)?["projects"].as_i64().unwrap_or(0);
    if projects > 0 {
        // Without the team, everyone would see them.
        return Err(conflict(format!(
            "{projects} project(s) belong to this team. Move or delete them first"
        )));
    }
    ctx.db.exec("DELETE FROM teams WHERE id=?1", [&id])?;
    ok()
}

#[derive(Deserialize)]
pub struct MemberBody {
    role: String,
}

pub async fn set_member(
    State(ctx): State<Ctx>,
    Path((id, user)): Path<(String, String)>,
    Json(b): Json<MemberBody>,
) -> ApiResult {
    view(&ctx, &id)?;
    if !["member", "viewer"].contains(&b.role.as_str()) {
        return Err(bad("Choose member or viewer"));
    }
    if ctx
        .db
        .scalar::<i64>("SELECT 1 FROM users WHERE id=?1", [&user])?
        .is_none()
    {
        return Err(not_found("User"));
    }
    ctx.db.exec(
        "INSERT INTO team_members (team_id, user_id, role) VALUES (?1,?2,?3) ON CONFLICT DO UPDATE SET role=excluded.role",
        [&id, &user, &b.role],
    )?;
    Ok(Json(view(&ctx, &id)?))
}

pub async fn remove_member(
    State(ctx): State<Ctx>,
    Path((id, user)): Path<(String, String)>,
) -> ApiResult {
    ctx.db.exec(
        "DELETE FROM team_members WHERE team_id=?1 AND user_id=?2",
        [&id, &user],
    )?;
    Ok(Json(view(&ctx, &id)?))
}
