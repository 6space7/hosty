//! Servers. The local machine is reached through its Docker socket. Remote machines need nothing
//! but SSH and Docker: a supervised `ssh -L` forwards their Docker socket to a local one, so every
//! other module treats all servers alike.
use crate::{app::Ctx, models::Server, util};
use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};
use std::{collections::HashMap, path::PathBuf, process::Stdio, sync::Mutex, time::Duration};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

pub struct Tunnels {
    dir: PathBuf,
    active: Mutex<HashMap<String, CancellationToken>>,
}

impl Tunnels {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            active: Mutex::default(),
        }
    }
    pub fn socket(&self, server_id: &str) -> PathBuf {
        self.dir
            .join("run")
            .join(format!("{}.sock", util::short(server_id)))
    }
    fn key(&self) -> PathBuf {
        self.dir.join("ssh/id_ed25519")
    }

    fn ssh(&self, server: &Server) -> Command {
        let mut cmd = Command::new("ssh");
        for opt in [
            "BatchMode=yes",
            "ConnectTimeout=10",
            "ServerAliveInterval=15",
            "ServerAliveCountMax=3",
            "StrictHostKeyChecking=accept-new", // trust on first use, refuse changed keys afterwards
            "IdentitiesOnly=yes",
        ] {
            cmd.args(["-o", opt]);
        }
        cmd.arg("-o").arg(format!(
            "UserKnownHostsFile={}",
            self.dir.join("ssh/known_hosts").display()
        ));
        cmd.arg("-o").arg(format!(
            "ControlPath={}",
            self.dir
                .join("run")
                .join(format!("{}.ctl", util::short(&server.id)))
                .display()
        ));
        cmd.arg("-i").arg(self.key()).args([
            "-p",
            &server.ssh_port.to_string(),
            "-l",
            &server.ssh_user,
        ]);
        cmd.stdin(Stdio::null()).kill_on_drop(true);
        cmd
    }

    /// Public half of the key Hosty uses for every remote server, generated on first use.
    pub async fn public_key(&self) -> Result<String> {
        let key = self.key();
        if !key.exists() {
            let out = Command::new("ssh-keygen")
                .args(["-q", "-t", "ed25519", "-N", "", "-C", "hosty", "-f"])
                .arg(&key)
                .output()
                .await;
            let out = out.context("ssh-keygen is required to manage remote servers")?;
            if !out.status.success() {
                bail!(
                    "ssh-keygen failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                );
            }
        }
        Ok(tokio::fs::read_to_string(key.with_extension("pub"))
            .await?
            .trim()
            .to_string())
    }

    pub async fn exec(&self, server: &Server, script: &str, timeout: Duration) -> Result<String> {
        let mut cmd = self.ssh(server);
        cmd.args(["-o", "ControlMaster=no", "--", &server.host, script]);
        let out = tokio::time::timeout(timeout, cmd.output())
            .await
            .map_err(|_| anyhow!("SSH command timed out"))??;
        if !out.status.success() {
            let err = String::from_utf8_lossy(&out.stderr);
            bail!(
                "{}",
                err.trim().lines().last().unwrap_or("SSH command failed")
            );
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    }

    /// Keeps a forwarded Docker socket alive until the server is removed.
    pub fn open(&self, ctx: &Ctx, server: &Server) {
        if server.is_local {
            return;
        }
        let token = {
            let mut active = self.active.lock().unwrap();
            if active.contains_key(&server.id) {
                return;
            }
            let token = ctx.shutdown.child_token();
            active.insert(server.id.clone(), token.clone());
            token
        };
        let (ctx, server) = (ctx.clone(), server.clone());
        tokio::spawn(async move {
            let mut delay = 1;
            loop {
                let socket = ctx.tunnels.socket(&server.id);
                let mut cmd = ctx.tunnels.ssh(&server);
                cmd.args([
                    "-N",
                    "-o",
                    "ControlMaster=yes",
                    "-o",
                    "ExitOnForwardFailure=yes",
                    "-o",
                    "StreamLocalBindUnlink=yes",
                    "-L",
                ])
                .arg(format!("{}:/var/run/docker.sock", socket.display()))
                .args(["--", &server.host])
                .stdout(Stdio::null())
                .stderr(Stdio::null());
                let started = std::time::Instant::now();
                match cmd.spawn() {
                    Ok(mut child) => tokio::select! {
                        _ = child.wait() => {}
                        _ = token.cancelled() => { let _ = child.kill().await; break }
                    },
                    Err(e) => tracing::error!("cannot start ssh: {e}"),
                }
                delay = if started.elapsed() > Duration::from_secs(60) {
                    1
                } else {
                    (delay * 2).min(60)
                };
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(delay)) => {}
                    _ = token.cancelled() => break,
                }
            }
            let _ = std::fs::remove_file(ctx.tunnels.socket(&server.id));
        });
    }

    pub fn close(&self, server_id: &str) {
        if let Some(token) = self.active.lock().unwrap().remove(server_id) {
            token.cancel();
        }
    }
}

/// Address of the interface that routes to the internet. No packet is sent.
pub fn detect_address() -> String {
    let probe = || {
        let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
        s.connect("1.1.1.1:53").ok()?;
        Some(s.local_addr().ok()?.ip().to_string())
    };
    probe().unwrap_or_else(|| "127.0.0.1".into())
}

pub fn register_local(ctx: &Ctx) -> Result<Server> {
    if ctx
        .db
        .scalar::<String>("SELECT id FROM servers WHERE is_local=1", [])?
        .is_none()
    {
        let host = ctx.cfg.public_host.clone().unwrap_or_else(detect_address);
        ctx.db.exec(
            "INSERT INTO servers (id, name, is_local, host, status, created_at) VALUES (?1,'This server',1,?2,'pending',?3)",
            rusqlite::params![util::id("srv"), host, util::now()],
        )?;
    }
    Ok(ctx
        .db
        .one("SELECT * FROM servers WHERE is_local=1", [])?
        .expect("inserted above"))
}

pub fn set_status(ctx: &Ctx, id: &str, status: &str, message: Option<&str>) -> Result<()> {
    let before: Option<Server> = ctx.db.server(id)?;
    let changed = ctx.db.exec(
        "UPDATE servers SET status=?2, status_message=?3 WHERE id=?1 AND (status<>?2 OR status_message IS NOT ?3)",
        rusqlite::params![id, status, message],
    )?;
    if changed > 0 {
        ctx.emit("server", None, None, Some(id));
    }
    let Some(server) = before else { return Ok(()) };
    let (action, title, good) = match (server.status.as_str(), status) {
        ("online", "offline") => (
            "server.offline",
            format!("Server {} is not reachable", server.name),
            false,
        ),
        ("offline", "online") => (
            "server.online",
            format!("Server {} is online", server.name),
            true,
        ),
        _ => return Ok(()),
    };
    ctx.activity("Hosty", action, &title, None, None);
    crate::notify::send(
        ctx,
        crate::notify::Note {
            event: "down".into(),
            title,
            detail: message.unwrap_or_default().into(),
            url: format!("{}/servers", ctx.dashboard_url()),
            subject: id.into(),
            at: crate::util::now(),
            good,
        },
    );
    Ok(())
}

/// Checks Docker, records capabilities and makes sure the proxy runs.
pub async fn bring_online(ctx: &Ctx, server: &Server) -> Result<()> {
    let docker = ctx.docker(server);
    let info = docker.info().await?;
    let summary = json!({
        "docker": info["ServerVersion"], "os": info["OperatingSystem"], "arch": info["Architecture"],
        "cpus": info["NCPU"], "memory": info["MemTotal"], "kernel": info["KernelVersion"],
    });
    ctx.db.exec(
        "UPDATE servers SET info=?2 WHERE id=?1",
        [&server.id, &summary.to_string()],
    )?;
    crate::proxy::ensure(ctx, server).await?;
    crate::proxy::sync(ctx, &server.id).await?;
    set_status(ctx, &server.id, "online", None)
}

/// Prepares a remote server: verifies SSH, installs Docker when missing, opens the tunnel.
pub async fn provision(ctx: &Ctx, server_id: &str) -> Result<()> {
    let Some(server) = ctx.db.server(server_id)? else {
        return Ok(());
    };
    let step = |m: &str| set_status(ctx, server_id, "provisioning", Some(m));
    let run = async {
        if !server.is_local {
            ctx.tunnels.public_key().await?;
            step("Connecting over SSH")?;
            ctx.tunnels
                .exec(&server, "true", Duration::from_secs(20))
                .await
                .context("Could not connect over SSH")?;
            if ctx
                .tunnels
                .exec(&server, "command -v docker", Duration::from_secs(20))
                .await
                .is_err()
            {
                step("Installing Docker")?;
                let script = "set -e; S=; [ \"$(id -u)\" = 0 ] || S='sudo -n'; curl -fsSL https://get.docker.com -o /tmp/get-docker.sh; \
                              $S sh /tmp/get-docker.sh; rm -f /tmp/get-docker.sh; \
                              [ \"$(id -u)\" = 0 ] || $S usermod -aG docker \"$(id -un)\"";
                ctx.tunnels
                    .exec(&server, script, Duration::from_secs(600))
                    .await
                    .context("Could not install Docker")?;
            }
            step("Opening secure tunnel")?;
            ctx.tunnels.close(server_id);
            ctx.tunnels.open(ctx, &server);
            let docker = ctx.docker(&server);
            let mut attempts = 0;
            while let Err(e) = docker.ping().await {
                attempts += 1;
                if attempts > 30 {
                    return Err(e.context("Connected, but the SSH user cannot access Docker"));
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
            }
        }
        step("Starting reverse proxy")?;
        bring_online(ctx, &server).await
    };
    if let Err(e) = run.await {
        set_status(ctx, server_id, "offline", Some(&format!("{e:#}")))?;
        return Err(e);
    }
    ctx.activity(
        "Hosty",
        "server.online",
        &format!("Server {} is online", server.name),
        None,
        None,
    );
    Ok(())
}

#[derive(Default)]
pub struct HostSample {
    pub cpu_total: u64,
    pub cpu_idle: u64,
    pub cpu_sys: u64,
    pub load: [f64; 3],
    /// Bytes read and written by whole disks since boot
    pub io: u64,
    /// Seconds since 1970
    pub boot: u64,
    pub cpu_model: String,
    pub mem_total: u64,
    pub mem_used: u64,
    pub rx: u64,
    pub tx: u64,
    pub disk_total: u64,
    pub disk_used: u64,
}

const HOST_SCRIPT: &str = "head -1 /proc/stat; grep btime /proc/stat; echo LOAD $(cat /proc/loadavg); grep -m1 '^model name' /proc/cpuinfo; sed 's/^/IO /' /proc/diskstats; grep -E '^(MemTotal|MemAvailable):' /proc/meminfo; grep : /proc/net/dev; echo DISK; df -Pk / | tail -1";

pub async fn host_sample(ctx: &Ctx, server: &Server) -> Result<HostSample> {
    let text = if server.is_local {
        let out = Command::new("sh")
            .args(["-c", HOST_SCRIPT])
            .stderr(Stdio::null())
            .output()
            .await?;
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        ctx.tunnels
            .exec(server, HOST_SCRIPT, Duration::from_secs(15))
            .await?
    };
    parse_host(&text).ok_or_else(|| anyhow!("unexpected host statistics"))
}

fn parse_host(text: &str) -> Option<HostSample> {
    let (sys, disk) = text.split_once("DISK\n")?;
    let mut s = HostSample::default();
    let mut available = 0;
    for line in sys.lines() {
        let nums = |l: &str| {
            l.split_whitespace()
                .filter_map(|v| v.parse::<u64>().ok())
                .collect::<Vec<_>>()
        };
        if let Some(rest) = line.strip_prefix("cpu ") {
            let v = nums(rest);
            s.cpu_total = v.iter().take(8).sum();
            s.cpu_idle = v.get(3)? + v.get(4)?;
            s.cpu_sys = v.get(2)? + v.get(5)? + v.get(6)?;
        } else if let Some(rest) = line.strip_prefix("btime ") {
            s.boot = rest.trim().parse().ok()?;
        } else if let Some(rest) = line.strip_prefix("LOAD ") {
            for (slot, v) in s.load.iter_mut().zip(rest.split_whitespace()) {
                *slot = v.parse().unwrap_or(0.0);
            }
        } else if let Some(rest) = line.strip_prefix("IO ") {
            // major minor name reads merged sectors ms writes merged sectors …
            let v: Vec<&str> = rest.split_whitespace().collect();
            if v.get(2).is_some_and(|name| is_disk(name)) {
                let sectors = |i: usize| v.get(i).and_then(|n| n.parse::<u64>().ok()).unwrap_or(0);
                s.io += (sectors(5) + sectors(9)) * 512;
            }
        } else if let Some(rest) = line.strip_prefix("model name") {
            s.cpu_model = rest.trim_start_matches([' ', '\t', ':']).trim().into();
        } else if let Some(rest) = line.strip_prefix("MemTotal:") {
            s.mem_total = nums(rest).first()? * 1024;
        } else if let Some(rest) = line.strip_prefix("MemAvailable:") {
            available = nums(rest).first()? * 1024;
        } else if let Some((name, rest)) = line.split_once(':') {
            let name = name.trim();
            // Count physical uplinks only, not loopback, bridges and container interfaces.
            if !["lo", "docker", "br-", "veth"]
                .iter()
                .any(|p| name.starts_with(p))
            {
                let v = nums(rest);
                s.rx += v.first()?;
                s.tx += v.get(8)?;
            }
        }
    }
    s.mem_used = s.mem_total.saturating_sub(available);
    let d: Vec<u64> = disk
        .split_whitespace()
        .filter_map(|v| v.parse().ok())
        .collect();
    s.disk_total = d.first()? * 1024;
    s.disk_used = d.get(1)? * 1024;
    Some(s)
}

/// Whole disks only: counting partitions, RAID and LVM as well would count every byte twice.
fn is_disk(name: &str) -> bool {
    if name.starts_with("nvme") || name.starts_with("mmcblk") {
        return !name.contains('p') && !name.contains("boot");
    }
    ["sd", "vd", "xvd", "hd"].iter().any(|p| {
        name.strip_prefix(p)
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase()))
    })
}

pub async fn details(ctx: &Ctx, server: &Server) -> Value {
    let mut v = serde_json::to_value(server).unwrap_or_default();
    let count = ctx.db.scalar::<i64>(
        "SELECT count(*) FROM services WHERE server_id=?1",
        [&server.id],
    );
    v["service_count"] = count.ok().flatten().unwrap_or(0).into();
    v["usage"] = ctx
        .db
        .one::<Value>(
            "SELECT * FROM metrics WHERE subject=?1 ORDER BY ts DESC LIMIT 1",
            [&server.id],
        )
        .ok()
        .flatten()
        .into();
    v
}

#[cfg(test)]
mod tests {
    #[test]
    fn host_statistics() {
        let s = super::parse_host(
            "cpu  10 0 10 70 10 0 0 0 0 0\nbtime 1700000000\nLOAD 0.50 0.40 0.30 1/200 99\nmodel name\t: Fast CPU @ 3GHz\nIO 8 0 sda 1 0 4 0 1 0 6 0\nIO 8 1 sda1 1 0 4 0 1 0 6 0\nIO 259 0 nvme0n1 1 0 1 0 1 0 1 0\nMemTotal: 1000 kB\nMemAvailable: 400 kB\n  eth0: 5 0 0 0 0 0 0 0 7 0\n    lo: 9 0 0 0 0 0 0 0 9 0\nDISK\n/dev/sda1 100 40 60 40% /\n",
        )
        .unwrap();
        assert_eq!(
            (s.cpu_total, s.cpu_idle, s.mem_used, s.rx, s.tx),
            (100, 80, 600 * 1024, 5, 7)
        );
        assert_eq!((s.cpu_sys, s.boot, s.io), (10, 1700000000, 12 * 512));
        assert_eq!(
            (s.load, s.cpu_model.as_str()),
            ([0.5, 0.4, 0.3], "Fast CPU @ 3GHz")
        );
        assert_eq!((s.disk_total, s.disk_used), (100 * 1024, 40 * 1024));
    }
}
