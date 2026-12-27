//! One-click templates: `templates/<id>/template.json` plus `compose.yaml`, embedded at build time.
use crate::util::random;
use anyhow::{Context, Result};
use rust_embed::RustEmbed;
use serde::{Deserialize, Serialize};

#[derive(RustEmbed)]
#[folder = "$CARGO_MANIFEST_DIR/templates"]
struct Files;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Template {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub website: String,
    /// Compose service and port that receive web traffic
    pub service: String,
    pub port: u16,
    #[serde(default)]
    pub variables: Vec<Variable>,
    #[serde(default)]
    pub compose: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Variable {
    pub key: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub default: String,
    /// Length of a random value to generate
    #[serde(default)]
    pub generate: Option<usize>,
}

impl Variable {
    pub fn initial(&self) -> String {
        self.generate
            .map(random)
            .unwrap_or_else(|| self.default.clone())
    }
}

fn text(path: &str) -> Option<String> {
    String::from_utf8(Files::get(path)?.data.into_owned()).ok()
}

pub fn get(id: &str) -> Result<Option<Template>> {
    let Some(meta) = text(&format!("{id}/template.json")) else {
        return Ok(None);
    };
    let mut t: Template = serde_json::from_str(&meta).with_context(|| format!("template {id}"))?;
    t.id = id.into();
    t.compose = text(&format!("{id}/compose.yaml"))
        .with_context(|| format!("template {id} has no compose.yaml"))?;
    Ok(Some(t))
}

pub fn all() -> Vec<Template> {
    let mut list: Vec<Template> = Files::iter()
        .filter_map(|p| p.strip_suffix("/template.json").map(String::from))
        .filter_map(|id| get(&id).ok().flatten())
        .collect();
    list.sort_by_key(|t| t.name.to_lowercase());
    list
}

#[cfg(test)]
mod tests {
    #[test]
    fn templates_are_complete() {
        let ids: Vec<_> = super::Files::iter()
            .filter_map(|p| p.split_once('/').map(|(d, _)| d.to_string()))
            .collect();
        assert!(!ids.is_empty());
        for id in ids {
            let t = super::get(&id).unwrap().unwrap();
            assert!(
                t.compose.contains(&format!("  {}:\n", t.service)),
                "{id}: service {} is not in the compose file",
                t.service
            );
            for v in &t.variables {
                assert!(
                    t.compose.contains(&format!("${{{}", v.key)),
                    "{id}: {} is unused",
                    v.key
                );
            }
            // Every referenced variable must be declared, or be one Hosty provides.
            for part in t.compose.split("${").skip(1) {
                let key: String = part
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .collect();
                assert!(
                    key.starts_with("HOSTY_") || t.variables.iter().any(|v| v.key == key),
                    "{id}: {key} is undeclared"
                );
            }
        }
    }
}
