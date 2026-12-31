//! Process configuration. Everything an operator changes day to day lives in the dashboard;
//! this is only what must be known before the database is open.
use clap::Args;
use std::path::PathBuf;

#[derive(Args, Clone, Debug)]
pub struct Config {
    /// Directory for the database, keys, logs and local backups
    #[arg(long, env = "HOSTY_DATA_DIR", default_value = "/var/lib/hosty")]
    pub data_dir: PathBuf,
    /// Address the dashboard and API listen on
    #[arg(long, env = "HOSTY_LISTEN", default_value = "0.0.0.0:8787")]
    pub listen: std::net::SocketAddr,
    /// Docker Engine socket of this machine
    #[arg(
        long,
        env = "HOSTY_DOCKER_SOCKET",
        default_value = "/var/run/docker.sock"
    )]
    pub docker_socket: PathBuf,
    /// Public IP or hostname of this machine (detected when omitted)
    #[arg(long, env = "HOSTY_PUBLIC_HOST")]
    pub public_host: Option<String>,
    /// Host address the reverse proxy binds to
    #[arg(long, env = "HOSTY_PROXY_BIND", default_value = "0.0.0.0")]
    pub proxy_bind: String,
    #[arg(long, env = "HOSTY_HTTP_PORT", default_value_t = 80)]
    pub http_port: u16,
    #[arg(long, env = "HOSTY_HTTPS_PORT", default_value_t = 443)]
    pub https_port: u16,
    /// Prefix for Docker resources; lets several instances share one engine
    #[arg(long, env = "HOSTY_NAMESPACE", default_value = "hosty")]
    pub namespace: String,
    /// Deployments and backups processed at the same time
    #[arg(long, env = "HOSTY_CONCURRENCY", default_value_t = 2)]
    pub concurrency: usize,
    /// Seconds between health reconciliation and metric samples
    #[arg(long, env = "HOSTY_MONITOR_INTERVAL", default_value_t = 30)]
    pub monitor_interval: u64,
    /// Percent of a disk in use from which old build cache is cleared; 0 never clears it
    #[arg(long, env = "HOSTY_CLEAN_DISK_AT", default_value_t = 85)]
    pub clean_disk_at: u8,
    /// Where the release channels are published; "off" never looks for updates
    #[arg(
        long,
        env = "HOSTY_UPDATE_URL",
        default_value = "https://raw.githubusercontent.com/Oddworks-Labs/hosty/channels"
    )]
    pub update_url: Option<String>,
}

impl Config {
    pub fn path(&self, sub: &str) -> PathBuf {
        self.data_dir.join(sub)
    }
    pub fn deployment_log(&self, id: &str) -> PathBuf {
        self.data_dir.join("logs").join(format!("{id}.log"))
    }
}
