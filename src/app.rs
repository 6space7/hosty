//! Shared application state and the small operations nearly every module needs.
use crate::{
    config::Config, crypto::Vault, db::Db, docker::Docker, models::*, servers::Tunnels, util,
};
use anyhow::{anyhow, Context, Result};
use base64::Engine as _;
use serde::Serialize;
use serde_json::json;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::{broadcast, Notify, Semaphore};
use tokio_util::sync::CancellationToken;

pub struct App {
    pub cfg: Config,
    pub db: Db,
    pub vault: Vault,
    pub http: reqwest::Client,
    pub events: broadcast::Sender<Event>,
    pub job_wake: Notify,
    pub notify_wake: Notify,
    /// Running deployments that can still be canceled
    pub cancels: Mutex<HashMap<String, CancellationToken>>,
    pub tunnels: Tunnels,
    pub proxy_lock: tokio::sync::Mutex<()>,
    /// Last observed container state per service, maintained by the monitor
    pub health: Mutex<HashMap<String, Health>>,
    /// Password hashing needs 19 MB each; one at a time bounds memory on small servers
    pub hashing: Semaphore,
    pub login_failures: Mutex<HashMap<String, (u32, i64)>>,
    /// GitHub Apps being created, by state
    pub github_pending: Mutex<HashMap<String, crate::github_app::Pending>>,
    /// Installation tokens and when to renew them, by connection
    pub github_tokens: Mutex<HashMap<String, (String, i64)>>,
    /// What the release channel offered when Hosty last looked
    pub update: Mutex<crate::update::Known>,
    pub shutdown: CancellationToken,
}
pub type Ctx = Arc<App>;

/// Tells connected dashboards what changed so they refetch only that.
#[derive(Clone, Debug, Serialize)]
pub struct Event {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub service_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Default, PartialEq)]
pub struct Health {
    /// running | degraded | crashed | stopped | unknown
    pub state: String,
    pub running: usize,
    pub total: usize,
    pub restarts: i64,
}

impl App {
    pub fn open(cfg: Config) -> Result<Ctx> {
        for dir in [
            "",
            "logs",
            "run",
            "ssh",
            "backups",
            "uploads",
            "builds",
            "docker",
            "bin",
            "snapshots",
        ] {
            let path = cfg.path(dir);
            std::fs::create_dir_all(&path)
                .with_context(|| format!("creating {}", path.display()))?;
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&cfg.data_dir, std::fs::Permissions::from_mode(0o700))?;
        let vault = Vault::open(&cfg.path("master.key"))?;
        let db = Db::open(&cfg.path("hosty.db"))?;
        let app = Arc::new(Self {
            tunnels: Tunnels::new(cfg.data_dir.clone()),
            vault,
            db,
            http: reqwest::Client::builder()
                .user_agent(concat!("hosty/", env!("HOSTY_VERSION")))
                .connect_timeout(Duration::from_secs(10))
                .pool_max_idle_per_host(0) // outbound calls are rare; idle TLS sessions only cost memory
                .build()?,
            events: broadcast::channel(64).0,
            job_wake: Notify::new(),
            notify_wake: Notify::new(),
            cancels: Mutex::default(),
            proxy_lock: tokio::sync::Mutex::new(()),
            health: Mutex::default(),
            hashing: Semaphore::new(1),
            login_failures: Mutex::default(),
            github_pending: Mutex::default(),
            github_tokens: Mutex::default(),
            update: Mutex::default(),
            shutdown: CancellationToken::new(),
            cfg,
        });
        app.write_registry_auth()?;
        Ok(app)
    }

    pub fn emit(
        &self,
        kind: &'static str,
        project_id: Option<&str>,
        service_id: Option<&str>,
        id: Option<&str>,
    ) {
        let own = |s: Option<&str>| s.map(String::from);
        let _ = self.events.send(Event {
            kind,
            project_id: own(project_id),
            service_id: own(service_id),
            id: own(id),
        });
    }

    pub fn activity(
        &self,
        actor: &str,
        action: &str,
        message: &str,
        project_id: Option<&str>,
        service_id: Option<&str>,
    ) {
        let result = self.db.exec(
            "INSERT INTO activity (actor, action, message, project_id, service_id, created_at) VALUES (?1,?2,?3,?4,?5,?6)",
            rusqlite::params![actor, action, message, project_id, service_id, util::now()],
        );
        if let Err(e) = result {
            tracing::warn!("could not record activity: {e:#}");
        }
        if let (Some(project), Some(service)) = (project_id, service_id) {
            crate::notify::from_activity(self, action, message, project, service);
        }
        self.emit("activity", project_id, service_id, None);
    }

    pub fn docker(&self, server: &Server) -> Docker {
        if server.is_local {
            Docker::new(&self.cfg.docker_socket)
        } else {
            Docker::new(self.tunnels.socket(&server.id))
        }
    }

    pub fn server_of(&self, service: &Service) -> Result<Server> {
        self.db
            .server(&service.server_id)?
            .ok_or_else(|| anyhow!("the server of this service no longer exists"))
    }
    pub fn docker_of(&self, service: &Service) -> Result<Docker> {
        Ok(self.docker(&self.server_of(service)?))
    }

    pub fn network(&self, project_id: &str) -> String {
        format!("{}-net-{}", self.cfg.namespace, util::short(project_id))
    }
    pub fn label(&self) -> String {
        format!("{}={}", crate::docker::LABEL_MANAGED, self.cfg.namespace)
    }

    /// `X-Registry-Auth` header for an image, when credentials for its registry are stored.
    pub fn registry_auth(&self, image: &str) -> Result<Option<String>> {
        let host = crate::docker::registry_of(image);
        let row: Option<serde_json::Value> = self
            .db
            .one("SELECT * FROM registries WHERE host=?1", [host])?;
        row.map(|r| {
            let password = self
                .vault
                .unseal(r["password_enc"].as_str().unwrap_or_default())?;
            let auth =
                json!({ "username": r["username"], "password": password, "serveraddress": host });
            Ok(base64::engine::general_purpose::URL_SAFE.encode(auth.to_string()))
        })
        .transpose()
    }

    /// Credentials for BuildKit and Compose, which read a Docker CLI configuration directory.
    pub fn write_registry_auth(&self) -> Result<()> {
        let rows: Vec<serde_json::Value> = self.db.all("SELECT * FROM registries", [])?;
        let mut auths = serde_json::Map::new();
        for r in rows {
            let host = r["host"].as_str().unwrap_or_default();
            let key = if host == "docker.io" {
                "https://index.docker.io/v1/"
            } else {
                host
            };
            let password = self
                .vault
                .unseal(r["password_enc"].as_str().unwrap_or_default())?;
            let pair = format!("{}:{password}", r["username"].as_str().unwrap_or_default());
            auths.insert(
                key.into(),
                json!({ "auth": base64::engine::general_purpose::STANDARD.encode(pair) }),
            );
        }
        write_private(
            &self.cfg.path("docker/config.json"),
            json!({ "auths": auths }).to_string().as_bytes(),
        )
    }

    /// The docker CLI drives BuildKit sessions and Compose; everything else uses the Engine API.
    pub fn docker_cli(&self, docker: &Docker) -> tokio::process::Command {
        let mut cmd = tokio::process::Command::new("docker");
        cmd.env("DOCKER_HOST", docker.host())
            .env("DOCKER_CONFIG", self.cfg.path("docker"))
            .env("DOCKER_BUILDKIT", "1")
            .env("DOCKER_CLI_HINTS", "false")
            .stdin(std::process::Stdio::null())
            .kill_on_drop(true);
        cmd
    }

    pub fn dashboard_url(&self) -> String {
        match self
            .db
            .setting("dashboard_domain")
            .filter(|d| !d.is_empty())
        {
            Some(d) => format!("https://{d}"),
            None => {
                let host = self
                    .db
                    .scalar::<String>("SELECT host FROM servers WHERE is_local=1", [])
                    .ok()
                    .flatten();
                format!(
                    "http://{}:{}",
                    host.as_deref().unwrap_or("localhost"),
                    self.cfg.listen.port()
                )
            }
        }
    }

    /// Host name for a service without a custom domain. Falls back to sslip.io, which resolves
    /// `anything.1.2.3.4.sslip.io` to 1.2.3.4, so apps get a working URL before any DNS setup.
    pub fn generated_host(&self, server: &Server, label: &str) -> (String, &'static str) {
        if let Some(base) = self
            .db
            .setting("base_domain")
            .filter(|b| !b.is_empty() && server.is_local)
        {
            return (format!("{label}.{base}"), "auto");
        }
        match server.host.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V4(ip)) => (format!("{label}.{ip}.sslip.io"), "off"),
            Ok(std::net::IpAddr::V6(ip)) => (
                format!("{label}.{}.sslip.io", ip.to_string().replace(':', "-")),
                "off",
            ),
            Err(_) => (format!("{label}.{}", server.host), "off"),
        }
    }
}

pub fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::{io::Write, os::unix::fs::OpenOptionsExt};
    let tmp = PathBuf::from(format!("{}.tmp", path.display()));
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(data)?;
    f.sync_all()?;
    std::fs::rename(tmp, path)?;
    Ok(())
}
