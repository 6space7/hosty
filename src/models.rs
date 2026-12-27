//! Persistent records and the queries shared between the API, the deployer and the monitor.
use crate::{db::de, db::Db, util};
use anyhow::Result;
use serde::{Deserialize, Serialize};

fn is_set<S: serde::Serializer>(v: &Option<String>, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_bool(v.is_some())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub email: String,
    pub name: String,
    #[serde(skip_serializing, default)]
    pub password_hash: String,
    pub role: String,
    pub created_at: i64,
    /// Clients only learn whether it is on
    #[serde(rename(serialize = "two_factor"), serialize_with = "is_set", default)]
    pub totp_enc: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Server {
    pub id: String,
    pub name: String,
    #[serde(deserialize_with = "de::bool")]
    pub is_local: bool,
    pub host: String,
    pub ssh_port: u16,
    pub ssh_user: String,
    pub status: String,
    pub status_message: Option<String>,
    #[serde(deserialize_with = "de::json")]
    pub info: serde_json::Value,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub slug: String,
    pub description: String,
    pub created_at: i64,
    /// Only members of this team see the project; everyone when empty
    pub team_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum Source {
    Git {
        url: String,
        #[serde(default)]
        branch: String,
        /// Subdirectory to build, for monorepos
        #[serde(default)]
        root: String,
        #[serde(default)]
        connection_id: Option<String>,
        /// `owner/name` at the provider, when connected
        #[serde(default)]
        repo: Option<String>,
    },
    Image {
        image: String,
    },
    /// Source archives sent by `hosty up`
    Upload,
    /// Compose text stored in the configuration
    #[default]
    Inline,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Builder {
    /// Dockerfile when there is one, Railpack otherwise
    #[default]
    Auto,
    Railpack,
    Dockerfile,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Strategy {
    /// Rolling unless the service has volumes or a public port
    #[default]
    Auto,
    Rolling,
    Recreate,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ServiceConfig {
    pub source: Source,
    pub builder: Builder,
    pub dockerfile: Option<String>,
    pub framework: Option<String>,
    pub build_command: Option<String>,
    pub start_command: Option<String>,
    /// Runs once in the new image before traffic switches, e.g. database migrations
    pub release_command: Option<String>,
    pub port: Option<u16>,
    /// False for background workers that accept no traffic
    pub http: bool,
    pub health_path: Option<String>,
    pub health_timeout: u32,
    pub replicas: u32,
    pub memory_mb: Option<u32>,
    pub cpus: Option<f64>,
    pub strategy: Strategy,
    pub auto_deploy: bool,
    pub previews: bool,
    pub engine: Option<String>,
    /// Host port for direct TCP access, mostly for databases
    pub public_port: Option<u16>,
    pub compose: Option<String>,
    pub compose_file: Option<String>,
    pub template: Option<String>,
    pub publish_ports: bool,
}

impl Default for ServiceConfig {
    fn default() -> Self {
        Self {
            source: Source::default(),
            builder: Builder::Auto,
            dockerfile: None,
            framework: None,
            build_command: None,
            start_command: None,
            release_command: None,
            port: None,
            http: true,
            health_path: None,
            health_timeout: 90,
            replicas: 1,
            memory_mb: None,
            cpus: None,
            strategy: Strategy::Auto,
            auto_deploy: true,
            previews: false,
            engine: None,
            public_port: None,
            compose: None,
            compose_file: None,
            template: None,
            publish_ports: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Service {
    pub id: String,
    pub project_id: String,
    pub server_id: String,
    pub name: String,
    pub slug: String,
    pub kind: String,
    #[serde(deserialize_with = "de::json")]
    pub config: ServiceConfig,
    pub desired_state: String,
    pub active_deployment_id: Option<String>,
    #[serde(skip_serializing, default)]
    pub webhook_secret_enc: String,
    #[serde(skip_serializing, default)]
    pub webhook_id: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Preview {
    pub id: String,
    pub service_id: String,
    pub number: i64,
    pub title: String,
    pub branch: String,
    pub url: Option<String>,
    pub host: Option<String>,
    pub active_deployment_id: Option<String>,
    #[serde(skip_serializing, default)]
    pub comment_id: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Deployment {
    pub id: String,
    pub service_id: String,
    pub preview_id: Option<String>,
    pub status: String,
    pub trigger: String,
    pub created_by: Option<String>,
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
    pub commit_message: Option<String>,
    pub commit_author: Option<String>,
    pub image: Option<String>,
    #[serde(deserialize_with = "de::json")]
    pub containers: Vec<String>,
    pub port: Option<u16>,
    #[serde(skip_serializing, default)]
    pub snapshot_enc: Option<String>,
    pub source_deployment_id: Option<String>,
    pub error: Option<String>,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
}
impl Deployment {
    pub fn finished(&self) -> bool {
        matches!(self.status.as_str(), "ready" | "failed" | "canceled")
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Domain {
    pub id: String,
    pub service_id: String,
    pub host: String,
    pub tls: String,
    pub redirect_to: Option<String>,
    pub target_service: Option<String>,
    pub target_port: Option<u16>,
    #[serde(deserialize_with = "de::bool")]
    pub generated: bool,
    pub created_at: i64,
}
impl Domain {
    pub fn url(&self) -> String {
        format!(
            "{}://{}",
            if self.tls == "off" { "http" } else { "https" },
            self.host
        )
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Volume {
    pub id: String,
    pub service_id: String,
    pub name: String,
    pub mount_path: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GitConnection {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub base_url: String,
    #[serde(skip_serializing, default)]
    pub token_enc: String,
    pub account: String,
    pub created_at: i64,
    /// Set for installations of a GitHub App, which have no token of their own
    pub app_id: Option<String>,
    pub installation_id: Option<i64>,
    /// Where to choose the repositories the app may see
    pub manage_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GithubApp {
    pub id: String,
    pub app_id: i64,
    pub slug: String,
    pub name: String,
    pub owner: String,
    pub owner_is_org: i64,
    pub base_url: String,
    pub html_url: String,
    #[serde(skip_serializing)]
    pub private_key_enc: String,
    #[serde(skip_serializing)]
    pub webhook_secret_enc: String,
    pub webhooks: i64,
    pub created_at: i64,
}

/// A command that runs inside a service on a schedule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub service_id: String,
    pub name: String,
    pub cron: String,
    pub command: String,
    pub container: Option<String>,
    pub timeout: i64,
    pub enabled: i64,
    #[serde(skip_serializing)]
    pub checked_at: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Backup {
    pub id: String,
    pub service_id: String,
    pub status: String,
    pub method: String,
    pub trigger: String,
    pub file: String,
    pub destination_id: Option<String>,
    pub size: Option<i64>,
    pub sha256: Option<String>,
    pub error: Option<String>,
    pub restored_at: Option<i64>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Destination {
    pub id: String,
    pub name: String,
    pub endpoint: String,
    pub region: String,
    pub bucket: String,
    pub prefix: String,
    pub access_key: String,
    #[serde(skip_serializing, default)]
    pub secret_key_enc: String,
    pub created_at: i64,
}

/// Fields set when a deployment is requested.
#[derive(Default, Clone)]
pub struct NewDeployment {
    pub trigger: &'static str,
    pub created_by: Option<String>,
    pub preview_id: Option<String>,
    pub branch: Option<String>,
    pub commit_sha: Option<String>,
    pub commit_message: Option<String>,
    pub commit_author: Option<String>,
    /// Reuse the image and settings of an earlier deployment instead of building
    pub image: Option<String>,
    pub snapshot_enc: Option<String>,
    pub port: Option<u16>,
    pub source_deployment_id: Option<String>,
}

impl Db {
    pub fn service(&self, id: &str) -> Result<Option<Service>> {
        self.one("SELECT * FROM services WHERE id=?1", [id])
    }
    pub fn project(&self, id: &str) -> Result<Option<Project>> {
        self.one("SELECT * FROM projects WHERE id=?1", [id])
    }
    pub fn server(&self, id: &str) -> Result<Option<Server>> {
        self.one("SELECT * FROM servers WHERE id=?1", [id])
    }
    pub fn deployment(&self, id: &str) -> Result<Option<Deployment>> {
        self.one("SELECT * FROM deployments WHERE id=?1", [id])
    }
    pub fn preview(&self, id: &str) -> Result<Option<Preview>> {
        self.one("SELECT * FROM previews WHERE id=?1", [id])
    }
    pub fn domains(&self, service_id: &str) -> Result<Vec<Domain>> {
        self.all(
            "SELECT * FROM domains WHERE service_id=?1 ORDER BY generated, created_at",
            [service_id],
        )
    }
    pub fn volumes(&self, service_id: &str) -> Result<Vec<Volume>> {
        self.all(
            "SELECT * FROM volumes WHERE service_id=?1 ORDER BY mount_path",
            [service_id],
        )
    }

    /// The address people should use: custom domains win over generated ones.
    pub fn primary_url(&self, service_id: &str) -> Result<Option<String>> {
        Ok(self
            .domains(service_id)?
            .into_iter()
            .find(|d| d.redirect_to.is_none())
            .map(|d| d.url()))
    }

    pub fn create_deployment(&self, service_id: &str, d: NewDeployment) -> Result<Deployment> {
        let id = util::id("dpl");
        self.exec(
            "INSERT INTO deployments (id, service_id, preview_id, status, trigger, created_by, branch, commit_sha, commit_message,
               commit_author, image, snapshot_enc, port, source_deployment_id, created_at)
             VALUES (?1,?2,?3,'queued',?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
            rusqlite::params![
                id, service_id, d.preview_id, d.trigger, d.created_by, d.branch, d.commit_sha, d.commit_message,
                d.commit_author, d.image, d.snapshot_enc, d.port, d.source_deployment_id, util::now()
            ],
        )?;
        Ok(self.deployment(&id)?.expect("just inserted"))
    }
}
