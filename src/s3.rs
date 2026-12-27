//! Just enough S3 for backups: signed PUT, GET and DELETE of single objects, path-style, so it
//! works with AWS, R2, B2, Garage, MinIO and friends.
use crate::{app::Ctx, crypto, docker::encode, models::Destination, util};
use anyhow::{anyhow, bail, Result};
use futures_util::StreamExt;
use reqwest::{Method, Response};
use std::path::Path;
use tokio::io::AsyncWriteExt;

const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

struct Signer<'a> {
    access: &'a str,
    secret: &'a str,
    region: &'a str,
}

impl Signer<'_> {
    fn authorization(
        &self,
        method: &str,
        host: &str,
        path: &str,
        payload: &str,
        stamp: &str,
    ) -> String {
        let date = &stamp[..8];
        let signed = "host;x-amz-content-sha256;x-amz-date";
        let canonical = format!("{method}\n{path}\n\nhost:{host}\nx-amz-content-sha256:{payload}\nx-amz-date:{stamp}\n\n{signed}\n{payload}");
        let scope = format!("{date}/{}/s3/aws4_request", self.region);
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{stamp}\n{scope}\n{}",
            crypto::sha256_hex(canonical)
        );
        let mut key =
            crypto::hmac_sha256(format!("AWS4{}", self.secret).as_bytes(), date.as_bytes());
        for part in [self.region, "s3", "aws4_request"] {
            key = crypto::hmac_sha256(&key, part.as_bytes());
        }
        let signature = hex::encode(crypto::hmac_sha256(&key, to_sign.as_bytes()));
        format!(
            "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed}, Signature={signature}",
            self.access
        )
    }
}

async fn request(
    ctx: &Ctx,
    d: &Destination,
    method: Method,
    key: &str,
    body: Option<(tokio::fs::File, u64, &str)>,
) -> Result<Response> {
    let base = reqwest::Url::parse(&d.endpoint)
        .map_err(|_| anyhow!("the storage endpoint is not a valid URL"))?;
    let host = match base.port() {
        Some(p) => format!("{}:{p}", base.host_str().unwrap_or_default()),
        None => base.host_str().unwrap_or_default().to_string(),
    };
    let full = [d.prefix.trim_matches('/'), key]
        .iter()
        .filter(|p| !p.is_empty())
        .copied()
        .collect::<Vec<_>>()
        .join("/");
    let path = format!(
        "/{}/{}",
        encode(&d.bucket),
        full.split('/').map(encode).collect::<Vec<_>>().join("/")
    );
    let payload = body.as_ref().map_or(EMPTY, |(_, _, sha)| sha);
    let stamp = util::compact_timestamp(util::now());
    let secret = ctx.vault.unseal(&d.secret_key_enc)?;
    let auth = Signer {
        access: &d.access_key,
        secret: &secret,
        region: &d.region,
    }
    .authorization(method.as_str(), &host, &path, payload, &stamp);
    let mut req = ctx
        .http
        .request(method, format!("{}://{host}{path}", base.scheme()))
        .header("x-amz-content-sha256", payload)
        .header("x-amz-date", stamp)
        .header("authorization", auth);
    if let Some((file, size, _)) = body {
        req = req
            .header("content-length", size)
            .body(reqwest::Body::wrap_stream(
                tokio_util::io::ReaderStream::with_capacity(file, 64 * 1024),
            ));
    }
    let res = req
        .send()
        .await
        .map_err(|e| anyhow!("could not reach the backup storage: {}", e.without_url()))?;
    if !res.status().is_success() {
        let status = res.status();
        let text = res.text().await.unwrap_or_default();
        let message = text
            .split("<Message>")
            .nth(1)
            .and_then(|t| t.split("</Message>").next())
            .unwrap_or("request refused");
        bail!("backup storage answered {status}: {message}");
    }
    Ok(res)
}

pub async fn put(ctx: &Ctx, d: &Destination, key: &str, file: &Path, sha256: &str) -> Result<()> {
    let f = tokio::fs::File::open(file).await?;
    let size = f.metadata().await?.len();
    request(ctx, d, Method::PUT, key, Some((f, size, sha256)))
        .await
        .map(drop)
}

pub async fn get(ctx: &Ctx, d: &Destination, key: &str, to: &Path) -> Result<()> {
    let mut stream = request(ctx, d, Method::GET, key, None)
        .await?
        .bytes_stream();
    let mut out = tokio::fs::File::create(to).await?;
    while let Some(chunk) = stream.next().await {
        out.write_all(&chunk?).await?;
    }
    out.sync_all().await?;
    Ok(())
}

pub async fn delete(ctx: &Ctx, d: &Destination, key: &str) -> Result<()> {
    request(ctx, d, Method::DELETE, key, None).await.map(drop)
}

/// Writes and removes a small object, so wrong credentials surface when they are entered.
pub async fn verify(ctx: &Ctx, d: &Destination) -> Result<()> {
    let path = ctx.cfg.path(&format!("run/verify-{}", util::random(8)));
    tokio::fs::write(&path, b"hosty").await?;
    let key = ".hosty-write-test";
    let result = put(ctx, d, key, &path, &crypto::sha256_hex("hosty")).await;
    let _ = tokio::fs::remove_file(path).await;
    result?;
    delete(ctx, d, key).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cross-checked against the reference algorithm: the signing key derivation from AWS's docs.
    #[test]
    fn signing_key_matches_aws_example() {
        let mut key =
            crypto::hmac_sha256(b"AWS4wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY", b"20150830");
        for part in ["us-east-1", "iam", "aws4_request"] {
            key = crypto::hmac_sha256(&key, part.as_bytes());
        }
        assert_eq!(
            hex::encode(key),
            "c4afb1cc5771d871763a393e44b703571b55cc28424d1a5e86da6ed3c154a4b9"
        );
    }
}
