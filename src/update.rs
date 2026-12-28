//! Finding new versions of Hosty and asking for one to be installed.
//!
//! Releases come in channels. Each channel is a small text file that names the release it
//! currently offers:
//!
//! ```text
//! version=0.2.0
//! tag=v0.2.0
//! build=214
//! notes=https://github.com/Oddworks-Labs/hosty/releases/tag/v0.2.0
//! ```
//!
//! Hosty runs without the rights to replace itself. It only writes the name of the channel into
//! a file in its data directory. A systemd unit that the installer sets up watches that file and
//! runs the installer of the new release as root, which puts the old version back if the new one
//! does not start.

use crate::{app::App, util};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::{path::Path, time::Duration};

pub const VERSION: &str = env!("HOSTY_VERSION");
pub const CHANNELS: [&str; 3] = ["stable", "beta", "edge"];
/// What the installer leaves behind when it has set up updates from the dashboard.
const WATCHER: &str = "/etc/systemd/system/hosty-update.path";
/// Where the installer reports how an update went.
const STATUS: &str = "/run/hosty-update/status";

/// Number of commits this build was made from; 0 when it was built by hand.
pub fn build() -> u64 {
    env!("HOSTY_BUILD_NUMBER").parse().unwrap_or(0)
}

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Release {
    pub version: String,
    pub tag: String,
    pub build: u64,
    pub notes: Option<String>,
}

/// What the last look at the channel found.
#[derive(Default, Clone)]
pub struct Known {
    pub checked_at: Option<i64>,
    pub channel: String,
    pub latest: Option<Release>,
    pub error: Option<String>,
}

pub fn parse(text: &str) -> Result<Release> {
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .map(str::trim)
            .filter(|v| !v.is_empty())
    };
    let tag = field("tag").context("the channel names no release")?;
    // The tag ends up in a command that runs as root; the installer checks it again.
    if !valid_tag(tag) {
        bail!("the channel names an unusual release: {tag}");
    }
    Ok(Release {
        version: field("version").unwrap_or(tag).to_string(),
        tag: tag.to_string(),
        build: field("build")
            .and_then(|b| b.parse().ok())
            .context("the channel has no build number")?,
        notes: field("notes")
            .filter(|n| n.starts_with("https://"))
            .map(String::from),
    })
}

fn valid_tag(tag: &str) -> bool {
    tag == "edge"
        || tag.strip_prefix('v').is_some_and(|v| {
            !v.is_empty()
                && v.len() < 40
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-')
        })
}

pub fn channel(app: &App) -> String {
    app.db
        .setting("update_channel")
        .or_else(|| std::env::var("HOSTY_CHANNEL").ok())
        .filter(|c| CHANNELS.contains(&c.as_str()))
        .unwrap_or_else(|| "stable".into())
}

pub fn automatic(app: &App) -> bool {
    app.db.setting("update_auto").as_deref() == Some("1")
}

/// Looks at the channel and remembers what it offers.
pub async fn check(app: &App) -> Known {
    let channel = channel(app);
    let found = match app.cfg.update_url.as_deref() {
        None | Some("") | Some("off") => Err(anyhow::anyhow!(
            "looking for updates is turned off on this server"
        )),
        Some(base) => fetch(app, &format!("{}/{channel}", base.trim_end_matches('/'))).await,
    };
    let known = Known {
        checked_at: Some(util::now()),
        channel,
        error: found.as_ref().err().map(|e| {
            tracing::debug!("update check: {e:#}");
            format!("Couldn't check for updates: {e}.")
        }),
        latest: found.ok(),
    };
    *app.update.lock().unwrap() = known.clone();
    known
}

async fn fetch(app: &App, url: &str) -> Result<Release> {
    let res = app
        .http
        .get(url)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .context("the update server could not be reached")?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        bail!("this channel has no release yet");
    }
    if !res.status().is_success() {
        bail!("the update server answered {}", res.status());
    }
    parse(&res.text().await?)
}

/// A newer build than this one. A build made by hand has no number and is never replaced by itself.
pub fn newer(latest: Option<&Release>) -> Option<&Release> {
    latest.filter(|r| build() > 0 && r.build > build())
}

/// Whether the installer set this server up to update itself.
pub fn can_apply() -> bool {
    Path::new(WATCHER).exists()
}

/// How the last update went: `(state, message)`, with state one of running, done, failed.
pub fn status() -> Option<(String, String)> {
    let text = std::fs::read_to_string(STATUS).ok()?;
    let field = |key: &str| {
        text.lines()
            .find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
            .map(String::from)
    };
    Some((field("state")?, field("message").unwrap_or_default()))
}

/// Asks the watcher to install what the channel offers. Hosty is restarted in the process.
pub fn request(app: &App) -> Result<()> {
    let path = app.cfg.path("update-request");
    std::fs::write(&path, format!("{}\n", channel(app)))
        .with_context(|| format!("writing {}", path.display()))
}

/// Runs on the monitor's hourly pass: looks every few hours, and updates by itself when asked to.
pub async fn tick(app: &App) {
    let last = app.update.lock().unwrap().checked_at.unwrap_or(0);
    if util::now() - last < 6 * 3_600_000 {
        return;
    }
    let known = check(app).await;
    let Some(release) = newer(known.latest.as_ref()) else {
        return;
    };
    if !automatic(app) || !can_apply() {
        return;
    }
    // A deployment would survive the restart, but there is no reason to interrupt one.
    let busy: i64 = app
        .db
        .scalar(
            "SELECT count(*) FROM deployments WHERE finished_at IS NULL",
            [],
        )
        .ok()
        .flatten()
        .unwrap_or(0);
    if busy > 0 {
        app.update.lock().unwrap().checked_at = None; // look again on the next pass
        return;
    }
    tracing::info!("updating to {} automatically", release.version);
    app.activity(
        "Hosty",
        "system.update",
        &format!("Updating to {} automatically", release.version),
        None,
        None,
    );
    if let Err(e) = request(app) {
        tracing::warn!("could not ask for the update: {e:#}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_files() {
        let r = parse("version=0.2.0\ntag=v0.2.0\nbuild=214\nnotes=https://example.com/v0.2.0\n")
            .unwrap();
        assert_eq!(
            (r.version.as_str(), r.tag.as_str(), r.build),
            ("0.2.0", "v0.2.0", 214)
        );
        assert_eq!(r.notes.as_deref(), Some("https://example.com/v0.2.0"));
        assert_eq!(
            parse("tag=edge\nbuild=7\nnotes=javascript:alert(1)\n")
                .unwrap()
                .notes,
            None
        );
        assert_eq!(
            parse("tag=v0.3.0-beta.1\nbuild=9\n").unwrap().version,
            "v0.3.0-beta.1"
        );
        for bad in [
            "",
            "version=1\nbuild=2\n",
            "tag=v1.0.0\n",
            "tag=v1; rm -rf /\nbuild=3\n",
            "tag=../x\nbuild=3\n",
            "tag=v\nbuild=1\n",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_numbered_builds_are_replaced() {
        let r = Release {
            version: "9".into(),
            tag: "v9".into(),
            build: u64::MAX,
            notes: None,
        };
        assert_eq!(newer(Some(&r)).is_some(), build() > 0);
        assert!(newer(None).is_none());
    }
}
