//! A deliberately small Docker Engine API client.
//!
//! It speaks HTTP/1.1 over a unix socket and covers only what Hosty needs. Remote servers use the
//! same code: their socket is forwarded over SSH (see `servers.rs`).
use anyhow::{anyhow, bail, Context, Result};
use bytes::{Buf, Bytes, BytesMut};
use http_body_util::{BodyExt, Full};
use hyper::{body::Incoming, Method, Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use serde_json::{json, Value};
use std::{path::PathBuf, time::Duration};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt},
    net::UnixStream,
    sync::mpsc,
};

/// Engine API version; Docker 25 and later.
const API: &str = "/v1.44";
pub const LABEL_MANAGED: &str = "hosty.managed";

#[derive(Clone, Debug)]
pub struct Docker {
    socket: PathBuf,
}

#[derive(Debug)]
pub struct DockerError {
    pub status: StatusCode,
    pub message: String,
}
impl std::fmt::Display for DockerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Docker: {}", self.message)
    }
}
impl std::error::Error for DockerError {}

pub fn is_status(e: &anyhow::Error, status: u16) -> bool {
    e.downcast_ref::<DockerError>()
        .is_some_and(|d| d.status.as_u16() == status)
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct LogLine {
    pub ts: String,
    pub stderr: bool,
    pub text: String,
}

pub struct ExecResult {
    pub code: i64,
    pub stderr: String,
}

pub fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn filters(labels: &[String]) -> String {
    encode(&json!({ "label": labels }).to_string())
}

/// Where networks go once Docker's default pools, which allow roughly thirty, are used up.
const OWN_SUBNETS: &str = "10.213.";

impl Docker {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    /// Value for `DOCKER_HOST` when shelling out to the docker CLI for BuildKit and Compose.
    pub fn host(&self) -> String {
        format!("unix://{}", self.socket.display())
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Result<Response<Incoming>> {
        let stream =
            tokio::time::timeout(Duration::from_secs(10), UnixStream::connect(&self.socket))
                .await
                .map_err(|_| anyhow!("timed out connecting to Docker"))?
                .with_context(|| format!("cannot reach Docker at {}", self.socket.display()))?;
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await?;
        tokio::spawn(async move {
            let _ = conn.with_upgrades().await;
        });
        let mut req = Request::builder()
            .method(method)
            .uri(format!("{API}{path}"))
            .header("Host", "docker");
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        let bytes = match &body {
            Some(v) => {
                req = req.header("Content-Type", "application/json");
                Bytes::from(serde_json::to_vec(v)?)
            }
            None => Bytes::new(),
        };
        let res = tx.send_request(req.body(Full::new(bytes))?).await?;
        if res.status().is_client_error() || res.status().is_server_error() {
            let status = res.status();
            let raw = res.into_body().collect().await?.to_bytes();
            let message = serde_json::from_slice::<Value>(&raw)
                .ok()
                .and_then(|v| v["message"].as_str().map(String::from))
                .unwrap_or_else(|| String::from_utf8_lossy(&raw).trim().to_string());
            return Err(DockerError { status, message }.into());
        }
        Ok(res)
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        let raw = self
            .send(method, path, &[], body)
            .await?
            .into_body()
            .collect()
            .await?
            .to_bytes();
        Ok(if raw.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&raw).unwrap_or(Value::Null)
        })
    }
    async fn get(&self, path: &str) -> Result<Value> {
        tokio::time::timeout(Duration::from_secs(30), self.call(Method::GET, path, None))
            .await
            .map_err(|_| anyhow!("Docker did not respond in time"))?
    }
    async fn post(&self, path: &str, body: Value) -> Result<Value> {
        self.call(Method::POST, path, Some(body)).await
    }
    /// DELETE that treats "already gone" as success.
    async fn delete(&self, path: &str) -> Result<()> {
        match self.call(Method::DELETE, path, None).await {
            Err(e) if is_status(&e, 404) => Ok(()),
            r => r.map(drop),
        }
    }

    pub async fn info(&self) -> Result<Value> {
        self.get("/info").await
    }
    pub async fn ping(&self) -> Result<()> {
        tokio::time::timeout(
            Duration::from_secs(5),
            self.call(Method::GET, "/_ping", None),
        )
        .await
        .map_err(|_| anyhow!("Docker did not respond in time"))?
        .map(drop)
    }

    // --- containers ---

    pub async fn create(&self, name: &str, spec: Value) -> Result<String> {
        let v = self
            .post(&format!("/containers/create?name={}", encode(name)), spec)
            .await?;
        v["Id"]
            .as_str()
            .map(String::from)
            .ok_or_else(|| anyhow!("Docker returned no container id"))
    }
    pub async fn start(&self, id: &str) -> Result<()> {
        self.call(Method::POST, &format!("/containers/{id}/start"), None)
            .await
            .map(drop)
    }
    pub async fn stop(&self, id: &str, grace_secs: u32) -> Result<()> {
        match self
            .call(
                Method::POST,
                &format!("/containers/{id}/stop?t={grace_secs}"),
                None,
            )
            .await
        {
            Err(e) if is_status(&e, 404) => Ok(()),
            r => r.map(drop),
        }
    }
    pub async fn restart(&self, id: &str) -> Result<()> {
        self.call(
            Method::POST,
            &format!("/containers/{id}/restart?t=10"),
            None,
        )
        .await
        .map(drop)
    }
    pub async fn keep_running(&self, id: &str) -> Result<()> {
        self.post(
            &format!("/containers/{id}/update"),
            json!({ "RestartPolicy": { "Name": "unless-stopped" } }),
        )
        .await
        .map(drop)
    }
    pub async fn pause(&self, id: &str, paused: bool) -> Result<()> {
        let action = if paused { "pause" } else { "unpause" };
        self.call(Method::POST, &format!("/containers/{id}/{action}"), None)
            .await
            .map(drop)
    }
    pub async fn remove(&self, id: &str) -> Result<()> {
        match self
            .delete(&format!("/containers/{id}?force=true&v=true"))
            .await
        {
            Err(e) if is_status(&e, 409) => Ok(()), // removal already in progress
            r => r,
        }
    }
    pub async fn inspect(&self, id: &str) -> Result<Value> {
        self.get(&format!("/containers/{id}/json")).await
    }
    /// Containers (running or not) carrying every given `key=value` label.
    pub async fn list(&self, labels: &[String]) -> Result<Vec<Value>> {
        let v = self
            .get(&format!(
                "/containers/json?all=true&filters={}",
                filters(labels)
            ))
            .await?;
        Ok(v.as_array().cloned().unwrap_or_default())
    }
    pub async fn stats(&self, id: &str) -> Result<Value> {
        self.get(&format!(
            "/containers/{id}/stats?stream=false&one-shot=true"
        ))
        .await
    }
    pub async fn wait(&self, id: &str) -> Result<i64> {
        let v = self
            .call(Method::POST, &format!("/containers/{id}/wait"), None)
            .await?;
        Ok(v["StatusCode"].as_i64().unwrap_or(-1))
    }

    /// Streams container output line by line until it ends or the receiver is dropped.
    pub async fn logs(
        &self,
        id: &str,
        tail: &str,
        since: Option<i64>,
        follow: bool,
    ) -> Result<mpsc::Receiver<LogLine>> {
        let tty = self.inspect(id).await?["Config"]["Tty"]
            .as_bool()
            .unwrap_or(false);
        let since = since
            .map(|s| format!("&since={}.{:03}", s / 1000, s % 1000))
            .unwrap_or_default();
        let path = format!("/containers/{id}/logs?stdout=true&stderr=true&timestamps=true&follow={follow}&tail={}{since}", encode(tail));
        let mut body = self.send(Method::GET, &path, &[], None).await?.into_body();
        let (tx, rx) = mpsc::channel(64);
        tokio::spawn(async move {
            let mut demux = Demux::new(tty);
            let mut partial = [BytesMut::new(), BytesMut::new()];
            loop {
                let frame = tokio::select! {
                    f = body.frame() => f,
                    _ = tx.closed() => return,
                };
                let Some(Ok(frame)) = frame else { break };
                let Ok(data) = frame.into_data() else {
                    continue;
                };
                demux.push(&data);
                while let Some((stderr, chunk)) = demux.next() {
                    let buf = &mut partial[usize::from(stderr)];
                    buf.extend_from_slice(&chunk);
                    while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                        let line = buf.split_to(pos + 1);
                        if tx.send(parse_log_line(&line, stderr)).await.is_err() {
                            return;
                        }
                    }
                    if buf.len() > 64 * 1024 {
                        let line = buf.split();
                        let _ = tx.send(parse_log_line(&line, stderr)).await;
                    }
                }
            }
            for (i, buf) in partial.iter().enumerate() {
                if !buf.is_empty() {
                    let _ = tx.send(parse_log_line(buf, i == 1)).await;
                }
            }
        });
        Ok(rx)
    }

    /// Runs a command inside a container, streaming stdin and stdout.
    pub async fn exec<R, W>(
        &self,
        id: &str,
        cmd: &[&str],
        env: &[String],
        stdin: Option<R>,
        stdout: &mut W,
    ) -> Result<ExecResult>
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send,
    {
        let spec = json!({ "AttachStdin": stdin.is_some(), "AttachStdout": true, "AttachStderr": true, "Cmd": cmd, "Env": env });
        let created = self.post(&format!("/containers/{id}/exec"), spec).await?;
        let exec = created["Id"]
            .as_str()
            .ok_or_else(|| anyhow!("Docker returned no exec id"))?
            .to_string();
        let headers = [("Connection", "Upgrade"), ("Upgrade", "tcp")];
        let res = self
            .send(
                Method::POST,
                &format!("/exec/{exec}/start"),
                &headers,
                Some(json!({ "Detach": false, "Tty": false })),
            )
            .await?;
        let upgraded = TokioIo::new(hyper::upgrade::on(res).await.context("attaching to exec")?);
        let (mut rd, mut wr) = tokio::io::split(upgraded);
        let feed = async {
            if let Some(mut input) = stdin {
                // The process may exit without draining stdin; its exit code tells the real story.
                let _ = tokio::io::copy(&mut input, &mut wr).await;
                let _ = wr.shutdown().await;
            }
            std::future::pending::<()>().await
        };
        let drain = async {
            let (mut demux, mut stderr) = (Demux::new(false), Vec::new());
            let mut buf = vec![0u8; 32 * 1024];
            loop {
                let n = rd.read(&mut buf).await?;
                if n == 0 {
                    break;
                }
                demux.push(&buf[..n]);
                while let Some((is_err, chunk)) = demux.next() {
                    if !is_err {
                        stdout.write_all(&chunk).await?;
                    } else if stderr.len() < 16 * 1024 {
                        stderr.extend_from_slice(&chunk);
                    }
                }
            }
            stdout.flush().await?;
            anyhow::Ok(String::from_utf8_lossy(&stderr).trim().to_string())
        };
        let stderr = tokio::select! {
            r = drain => r?,
            _ = feed => unreachable!("feed never resolves"),
        };
        let code = self.get(&format!("/exec/{exec}/json")).await?["ExitCode"]
            .as_i64()
            .unwrap_or(-1);
        Ok(ExecResult { code, stderr })
    }

    /// Runs a short command and returns its output, failing on a non-zero exit code.
    pub async fn exec_ok(&self, id: &str, cmd: &[&str], input: Option<&[u8]>) -> Result<String> {
        let mut out = Vec::new();
        let res = self.exec(id, cmd, &[], input, &mut out).await?;
        let out = String::from_utf8_lossy(&out).trim().to_string();
        if res.code != 0 {
            bail!(
                "{}",
                if res.stderr.is_empty() {
                    out
                } else {
                    res.stderr
                }
            );
        }
        Ok(out)
    }

    // --- images ---

    pub async fn image(&self, reference: &str) -> Result<Option<Value>> {
        match self
            .get(&format!("/images/{}/json", encode(reference)))
            .await
        {
            Ok(v) => Ok(Some(v)),
            Err(e) if is_status(&e, 404) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Pulls an image, trying again when the connection to the registry breaks.
    pub async fn pull(
        &self,
        reference: &str,
        auth: Option<String>,
        mut progress: impl FnMut(&str),
    ) -> Result<()> {
        let mut attempt = 1;
        loop {
            match self
                .pull_once(reference, auth.as_deref(), &mut progress)
                .await
            {
                Err(e)
                    if attempt < 3
                        && ![
                            "not found",
                            "denied",
                            "unauthorized",
                            "invalid",
                            "no matching manifest",
                        ]
                        .iter()
                        .any(|s| format!("{e:#}").to_lowercase().contains(s)) =>
                {
                    progress(&format!("Pulling {reference} failed ({e:#}), trying again"));
                    tokio::time::sleep(std::time::Duration::from_secs(3 * attempt)).await;
                    attempt += 1;
                }
                r => return r,
            }
        }
    }

    async fn pull_once(
        &self,
        reference: &str,
        auth: Option<&str>,
        progress: &mut impl FnMut(&str),
    ) -> Result<()> {
        let (name, tag) = split_reference(reference);
        let headers: Vec<(&str, &str)> = auth.iter().map(|a| ("X-Registry-Auth", *a)).collect();
        let path = format!(
            "/images/create?fromImage={}&tag={}",
            encode(name),
            encode(tag)
        );
        let mut body = self
            .send(Method::POST, &path, &headers, None)
            .await?
            .into_body();
        let mut buf = BytesMut::new();
        while let Some(frame) = body.frame().await {
            if let Ok(data) = frame?.into_data() {
                buf.extend_from_slice(&data);
            }
            while let Some(pos) = buf.iter().position(|b| *b == b'\n') {
                let line = buf.split_to(pos + 1);
                let Ok(v) = serde_json::from_slice::<Value>(&line) else {
                    continue;
                };
                if let Some(err) = v["error"].as_str() {
                    bail!("{err}");
                }
                // Per-layer progress bars are noise in a log file.
                if let Some(s) = v["status"]
                    .as_str()
                    .filter(|_| v["progressDetail"].as_object().is_none_or(|p| p.is_empty()))
                {
                    match v["id"].as_str() {
                        Some(id) if s == "Pull complete" || s == "Already exists" => {
                            progress(&format!("{id}: {s}"))
                        }
                        Some(_) => {}
                        None => progress(s),
                    }
                }
            }
        }
        Ok(())
    }

    pub async fn image_tags(&self) -> Result<Vec<String>> {
        let list = self.get("/images/json").await?;
        Ok(list
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|i| i["RepoTags"].as_array().into_iter().flatten())
            .filter_map(|t| t.as_str().map(String::from))
            .collect())
    }

    pub async fn remove_image(&self, reference: &str) -> Result<()> {
        match self.delete(&format!("/images/{}", encode(reference))).await {
            Err(e) if is_status(&e, 409) => Ok(()), // still used by another container
            r => r,
        }
    }

    /// Clears build cache that no build uses, or only what was last used before `unused_for`.
    pub async fn prune_build_cache(&self, unused_for: Option<&str>) -> Result<u64> {
        let path = match unused_for {
            Some(age) => format!(
                "/build/prune?all=true&filters={}",
                encode(&json!({ "until": [age] }).to_string())
            ),
            None => "/build/prune".into(),
        };
        Ok(
            self.call(Method::POST, &path, None).await?["SpaceReclaimed"]
                .as_u64()
                .unwrap_or(0),
        )
    }

    // --- networks and volumes ---

    pub async fn ensure_network(&self, name: &str, labels: Value) -> Result<()> {
        match self.get(&format!("/networks/{}", encode(name))).await {
            Ok(_) => return Ok(()),
            Err(e) if is_status(&e, 404) => {}
            Err(e) => return Err(e),
        }
        let spec = json!({ "Name": name, "Driver": "bridge", "Labels": labels });
        match self.post("/networks/create", spec.clone()).await {
            Ok(_) => return Ok(()),
            Err(e) if is_status(&e, 409) => return Ok(()),
            Err(e) if e.to_string().contains("address pool") => {}
            Err(e) => return Err(e),
        }
        // Docker's default pools allow roughly thirty networks. Fall back to small explicit subnets.
        for n in 0..=255u8 {
            let mut spec = spec.clone();
            spec["IPAM"] = json!({ "Config": [{ "Subnet": format!("{OWN_SUBNETS}{n}.0/24") }] });
            if self.post("/networks/create", spec).await.is_ok() {
                return Ok(());
            }
        }
        bail!("no free subnet is left for a private network on this server")
    }

    /// The subnet Compose must ask for when it creates this network, if Docker's pools are used up.
    /// Stays the same for a network that exists, because a changed one would be made anew.
    pub async fn subnet_for(&self, name: &str) -> Result<Option<String>> {
        let own = |n: &Value| {
            n["IPAM"]["Config"][0]["Subnet"]
                .as_str()
                .filter(|s| s.starts_with(OWN_SUBNETS))
                .map(String::from)
        };
        match self.get(&format!("/networks/{}", encode(name))).await {
            Ok(n) => return Ok(own(&n)),
            Err(e) if is_status(&e, 404) => {}
            Err(e) => return Err(e),
        }
        let probe = format!("{name}-probe");
        self.ensure_network(&probe, json!({})).await?;
        let n = self.get(&format!("/networks/{}", encode(&probe))).await;
        self.remove_network(&probe).await?;
        Ok(own(&n?))
    }

    pub async fn connect(&self, network: &str, container: &str) -> Result<()> {
        match self
            .post(
                &format!("/networks/{}/connect", encode(network)),
                json!({ "Container": container }),
            )
            .await
        {
            Err(e) if e.to_string().contains("already exists") => Ok(()),
            r => r.map(drop),
        }
    }

    pub async fn networks(&self, labels: &[String]) -> Result<Vec<Value>> {
        Ok(self
            .get(&format!("/networks?filters={}", filters(labels)))
            .await?
            .as_array()
            .cloned()
            .unwrap_or_default())
    }

    /// Detaches whatever is still attached, then removes the network.
    pub async fn remove_network(&self, name: &str) -> Result<()> {
        let path = format!("/networks/{}", encode(name));
        let net = match self.get(&path).await {
            Ok(n) => n,
            Err(e) if is_status(&e, 404) => return Ok(()),
            Err(e) => return Err(e),
        };
        for id in net["Containers"]
            .as_object()
            .into_iter()
            .flat_map(|m| m.keys())
        {
            let _ = self
                .post(
                    &format!("{path}/disconnect"),
                    json!({ "Container": id, "Force": true }),
                )
                .await;
        }
        self.delete(&path).await
    }

    pub async fn ensure_volume(&self, name: &str, labels: Value) -> Result<()> {
        self.post("/volumes/create", json!({ "Name": name, "Labels": labels }))
            .await
            .map(drop)
    }
    pub async fn volumes(&self, labels: &[String]) -> Result<Vec<Value>> {
        let v = self
            .get(&format!("/volumes?filters={}", filters(labels)))
            .await?;
        Ok(v["Volumes"].as_array().cloned().unwrap_or_default())
    }
    pub async fn remove_volume(&self, name: &str) -> Result<()> {
        self.delete(&format!("/volumes/{}?force=true", encode(name)))
            .await
    }
}

/// Splits `repo[:tag|@digest]`, minding registry ports such as `localhost:5000/app`.
pub fn split_reference(reference: &str) -> (&str, &str) {
    if let Some((name, digest)) = reference.split_once('@') {
        return (name, digest);
    }
    match reference.rsplit_once(':') {
        Some((name, tag)) if !tag.contains('/') => (name, tag),
        _ => (reference, "latest"),
    }
}

/// Registry host of an image reference, following Docker's own rules.
pub fn registry_of(reference: &str) -> &str {
    match reference.split_once('/') {
        Some((first, _)) if first.contains(['.', ':']) || first == "localhost" => first,
        _ => "docker.io",
    }
}

fn parse_log_line(raw: &[u8], stderr: bool) -> LogLine {
    let line = String::from_utf8_lossy(raw);
    let line = line.trim_end_matches(['\n', '\r']);
    let (ts, text) = line.split_once(' ').unwrap_or((line, ""));
    LogLine {
        ts: ts.to_string(),
        stderr,
        text: text.to_string(),
    }
}

/// Decoder for Docker's multiplexed stdout/stderr framing.
struct Demux {
    buf: BytesMut,
    raw: bool,
}
impl Demux {
    fn new(raw: bool) -> Self {
        Self {
            buf: BytesMut::new(),
            raw,
        }
    }
    fn push(&mut self, data: &[u8]) {
        self.buf.extend_from_slice(data);
    }
    fn next(&mut self) -> Option<(bool, Bytes)> {
        if self.raw {
            return (!self.buf.is_empty()).then(|| (false, self.buf.split().freeze()));
        }
        if self.buf.len() < 8 {
            return None;
        }
        let len = u32::from_be_bytes([self.buf[4], self.buf[5], self.buf[6], self.buf[7]]) as usize;
        if self.buf.len() < 8 + len {
            return None;
        }
        let stderr = self.buf[0] == 2;
        self.buf.advance(8);
        Some((stderr, self.buf.split_to(len).freeze()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references() {
        assert_eq!(split_reference("nginx"), ("nginx", "latest"));
        assert_eq!(split_reference("nginx:1.27"), ("nginx", "1.27"));
        assert_eq!(
            split_reference("localhost:5000/a/b"),
            ("localhost:5000/a/b", "latest")
        );
        assert_eq!(split_reference("a/b@sha256:ff"), ("a/b", "sha256:ff"));
        assert_eq!(registry_of("ghcr.io/a/b"), "ghcr.io");
        assert_eq!(registry_of("library/nginx"), "docker.io");
        assert_eq!(registry_of("localhost:5000/a"), "localhost:5000");
    }

    #[test]
    fn demux_handles_split_frames() {
        let mut d = Demux::new(false);
        d.push(&[1, 0, 0, 0, 0, 0, 0, 3, b'a']);
        assert!(d.next().is_none());
        d.push(&[b'b', b'c', 2, 0, 0, 0, 0, 0, 0, 1, b'!']);
        assert_eq!(d.next(), Some((false, Bytes::from_static(b"abc"))));
        assert_eq!(d.next(), Some((true, Bytes::from_static(b"!"))));
        assert!(d.next().is_none());
    }
}
