//! Secrets at rest (XChaCha20-Poly1305), token hashing and password hashing.
use anyhow::{anyhow, bail, Context, Result};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use base64::{engine::general_purpose::STANDARD_NO_PAD as B64, Engine};
use chacha20poly1305::{aead::Aead, KeyInit, XChaCha20Poly1305, XNonce};
use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use std::{io::Write, os::unix::fs::OpenOptionsExt, path::Path};

pub struct Vault(XChaCha20Poly1305);

impl Vault {
    /// Loads the master key, creating it on first start.
    pub fn open(path: &Path) -> Result<Self> {
        let key = match std::fs::read(path) {
            Ok(k) => k,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let mut key = vec![0u8; 32];
                getrandom::fill(&mut key).map_err(|e| anyhow!("no system randomness: {e}"))?;
                let mut f = std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(path)?;
                f.write_all(&key)?;
                f.sync_all()?;
                key
            }
            Err(e) => return Err(e).context("reading master key"),
        };
        if key.len() != 32 {
            bail!("master key at {} is corrupt", path.display());
        }
        Ok(Self(
            XChaCha20Poly1305::new_from_slice(&key).expect("length checked"),
        ))
    }

    pub fn seal(&self, plain: &str) -> String {
        let mut nonce = [0u8; 24];
        getrandom::fill(&mut nonce).expect("system randomness is available");
        let mut out = nonce.to_vec();
        out.extend(
            self.0
                .encrypt(XNonce::from_slice(&nonce), plain.as_bytes())
                .expect("in-memory encryption"),
        );
        B64.encode(out)
    }

    pub fn unseal(&self, sealed: &str) -> Result<String> {
        let raw = B64.decode(sealed).context("malformed secret")?;
        if raw.len() < 24 {
            bail!("malformed secret");
        }
        let plain = self
            .0
            .decrypt(XNonce::from_slice(&raw[..24]), &raw[24..])
            .map_err(|_| anyhow!("could not decrypt a stored secret; was master.key replaced?"))?;
        Ok(String::from_utf8(plain)?)
    }
}

pub fn sha256_hex(data: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(data.as_ref()))
}

pub fn hmac_sha256(key: &[u8], data: &[u8]) -> Vec<u8> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("hmac accepts any key length");
    mac.update(data);
    mac.finalize().into_bytes().to_vec()
}

pub fn constant_eq(a: &[u8], b: &[u8]) -> bool {
    use subtle::ConstantTimeEq;
    a.ct_eq(b).into()
}

pub fn hash_password(password: &str) -> Result<String> {
    let mut salt = [0u8; 16];
    getrandom::fill(&mut salt).map_err(|e| anyhow!("no system randomness: {e}"))?;
    let salt = SaltString::encode_b64(&salt).map_err(|e| anyhow!("{e}"))?;
    Ok(argon2::Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map_err(|e| anyhow!("{e}"))?
        .to_string())
}

pub fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|h| {
            argon2::Argon2::default()
                .verify_password(password.as_bytes(), &h)
                .is_ok()
        })
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_round_trip_and_tamper_detection() {
        let dir = std::env::temp_dir().join(format!("hosty-vault-{}", crate::util::random(8)));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("master.key");
        let sealed = Vault::open(&path).unwrap().seal("hunter2 ✓");
        let vault = Vault::open(&path).unwrap();
        assert_eq!(vault.unseal(&sealed).unwrap(), "hunter2 ✓");
        let mut raw = B64.decode(&sealed).unwrap();
        *raw.last_mut().unwrap() ^= 1;
        assert!(vault.unseal(&B64.encode(raw)).is_err());
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn passwords() {
        let h = hash_password("correct horse").unwrap();
        assert!(
            verify_password("correct horse", &h)
                && !verify_password("wrong", &h)
                && !verify_password("x", "junk")
        );
    }
}
