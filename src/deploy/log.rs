//! Append-only deployment log. One line per entry: `<unix ms>\t<stream>\t<text>`.
use crate::util;
use anyhow::Result;
use std::{fs::File, io::Write, path::Path, sync::Mutex};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

pub struct DeployLog {
    file: Mutex<File>,
    secrets: Mutex<Vec<String>>,
}

impl DeployLog {
    pub fn open(path: &Path) -> Result<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        Ok(Self {
            file: Mutex::new(file),
            secrets: Mutex::default(),
        })
    }

    /// Values that must never appear in the log. Short ones are skipped: masking "1" or "true"
    /// would only garble the output. Output arrives line by line, so a private key or another value
    /// of several lines is masked by its lines as well.
    pub fn mask<'a>(&self, values: impl Iterator<Item = &'a String>) {
        let mut list: Vec<String> = values
            .flat_map(|v| std::iter::once(v.as_str()).chain(v.lines().map(str::trim)))
            .filter(|v| v.len() >= 8)
            .map(String::from)
            .collect();
        list.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        list.dedup();
        *self.secrets.lock().unwrap() = list;
    }

    fn write(&self, stream: &str, text: &str) {
        let mut text = strip_ansi(text);
        for s in self.secrets.lock().unwrap().iter() {
            if text.contains(s.as_str()) {
                text = text.replace(s.as_str(), "••••••");
            }
        }
        let mut out = String::new();
        for line in text.lines() {
            out.push_str(&format!("{}\t{stream}\t{line}\n", util::now()));
        }
        let _ = self.file.lock().unwrap().write_all(out.as_bytes());
    }
    /// A phase heading.
    pub fn step(&self, text: &str) {
        self.write("step", text);
    }
    pub fn info(&self, text: &str) {
        self.write("info", text);
    }
    pub fn error(&self, text: &str) {
        self.write("error", text);
    }
    pub fn out(&self, text: &str) {
        self.write("out", text);
    }

    pub async fn pipe(&self, reader: impl AsyncRead + Unpin) {
        let mut lines = BufReader::new(reader).split(b'\n');
        while let Ok(Some(line)) = lines.next_segment().await {
            let line = String::from_utf8_lossy(&line);
            let line = line.trim_end();
            if !line.is_empty() {
                self.out(line.rsplit('\r').next().unwrap_or(line));
            }
        }
    }

    /// Runs a command, sending all output to the log.
    pub async fn command(&self, mut cmd: tokio::process::Command) -> Result<bool> {
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn()?;
        let (out, err) = (
            child.stdout.take().expect("piped"),
            child.stderr.take().expect("piped"),
        );
        let (_, _, status) = tokio::join!(self.pipe(out), self.pipe(err), child.wait());
        Ok(status?.success())
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.next() == Some('[') {
                chars.by_ref().find(|c| c.is_ascii_alphabetic());
            }
        } else if !c.is_control() || c == '\n' || c == '\t' {
            out.push(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn masks_secrets_and_strips_ansi() {
        let path = std::env::temp_dir().join(format!("hosty-log-{}", util::random(8)));
        let log = DeployLog::open(&path).unwrap();
        log.mask(
            [
                "supersecret".to_string(),
                "1".to_string(),
                "BEGIN\nfirst-half\r\n  second-half\nEND".to_string(),
            ]
            .iter(),
        );
        log.out("\u{1b}[32mtoken=supersecret 1\u{1b}[0m");
        log.out("key: first-half");
        log.out("second-half");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("-half") && text.contains("\tkey: ••••••\n"),
            "{text}"
        );
        let text = text.lines().next().unwrap().to_string() + "\n";
        assert!(text.ends_with("\tout\ttoken=•••••• 1\n"), "{text}");
        std::fs::remove_file(path).unwrap();
    }
}
