//! Environment resolution: shared project variables, service variables, production/preview targets
//! and `${{service.KEY}}` references.
use crate::{app::App, engines, models::*};
use anyhow::{bail, Result};
use serde::Deserialize;
use std::collections::BTreeMap;

pub type Env = BTreeMap<String, String>;

#[derive(Deserialize)]
struct Row {
    key: String,
    value_enc: String,
    target: String,
}

fn load(app: &App, column: &str, owner: &str, target: &str) -> Result<Env> {
    let rows: Vec<Row> = app.db.all(
        &format!("SELECT key, value_enc, target FROM variables WHERE {column}=?1"),
        [owner],
    )?;
    let mut env = Env::new();
    // Specific targets override `all`.
    for wanted in ["all", target] {
        for r in rows.iter().filter(|r| r.target == wanted) {
            env.insert(r.key.clone(), app.vault.unseal(&r.value_enc)?);
        }
    }
    Ok(env)
}

/// Values other services can reference. Databases additionally offer connection details.
pub fn exported(app: &App, service: &Service, target: &str) -> Result<Env> {
    let mut env = load(app, "service_id", &service.id, target)?;
    env.insert("HOST".into(), service.slug.clone());
    if let Some(engine) = service.config.engine.as_deref().and_then(engines::find) {
        env.insert(
            engine.url_key().into(),
            engine.url(&env, &service.slug, engine.port),
        );
        env.insert("URL".into(), env[engine.url_key()].clone());
        env.insert("PORT".into(), engine.port.to_string());
    } else {
        if let Some(port) = service.config.port {
            env.entry("PORT".into()).or_insert_with(|| port.to_string());
        }
        if let Some(url) = app.db.primary_url(&service.id)? {
            env.insert("PUBLIC_URL".into(), url);
        }
    }
    Ok(env)
}

/// The final environment of a service.
pub fn resolve(app: &App, service: &Service, target: &str) -> Result<Env> {
    let own = load(app, "service_id", &service.id, target)?;
    if service.kind == "database" {
        return Ok(own);
    }
    let shared = load(app, "project_id", &service.project_id, target)?;
    let siblings: Vec<Service> = app.db.all(
        "SELECT * FROM services WHERE project_id=?1",
        [&service.project_id],
    )?;
    let mut merged = shared.clone();
    merged.extend(own);
    let lookup = |scope: &str, key: &str, local: &Env| -> Result<Option<String>> {
        Ok(match scope {
            "" => local.get(key).cloned(),
            "shared" => shared.get(key).cloned(),
            slug => match siblings.iter().find(|s| s.slug == slug) {
                Some(s) => exported(app, s, target)?.get(key).cloned(),
                None => None,
            },
        })
    };
    let mut out = Env::new();
    for (key, value) in &merged {
        out.insert(key.clone(), expand(key, value, &merged, &lookup, 0)?);
    }
    Ok(out)
}

type Lookup<'a> = &'a dyn Fn(&str, &str, &Env) -> Result<Option<String>>;

fn expand(name: &str, value: &str, local: &Env, lookup: Lookup, depth: usize) -> Result<String> {
    if depth > 8 {
        bail!("{name} contains a circular reference");
    }
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(start) = rest.find("${{") {
        let Some(end) = rest[start..].find("}}") else {
            break;
        };
        out.push_str(&rest[..start]);
        let reference = rest[start + 3..start + end].trim();
        let (scope, key) = reference.split_once('.').unwrap_or(("", reference));
        match lookup(scope, key, local)? {
            Some(v) => out.push_str(&expand(name, &v, local, lookup, depth + 1)?),
            None => bail!("{name} references ${{{{{reference}}}}}, which does not exist"),
        }
        rest = &rest[start + end + 2..];
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(value: &str, local: &[(&str, &str)]) -> Result<String> {
        let local: Env = local
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let lookup = |scope: &str, key: &str, local: &Env| {
            Ok(match (scope, key) {
                ("", k) => local.get(k).cloned(),
                ("db", "URL") => Some("pg://db".into()),
                _ => None,
            })
        };
        expand("X", value, &local, &lookup, 0)
    }

    #[test]
    fn references() {
        assert_eq!(
            run("${{ db.URL }}/x?u=${{USER}}", &[("USER", "me")]).unwrap(),
            "pg://db/x?u=me"
        );
        assert_eq!(
            run("plain ${SHELL} ${{unclosed", &[]).unwrap(),
            "plain ${SHELL} ${{unclosed"
        );
        assert!(run("${{db.NOPE}}", &[])
            .unwrap_err()
            .to_string()
            .contains("${{db.NOPE}}, which does not exist"));
        assert!(run("${{A}}", &[("A", "${{B}}"), ("B", "${{A}}")])
            .unwrap_err()
            .to_string()
            .contains("circular"));
    }
}
