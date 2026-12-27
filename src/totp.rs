//! Time-based one-time codes (RFC 6238), as every authenticator app makes them.
use crate::{app::Ctx, crypto, models::User};
use anyhow::{anyhow, Result};
use ring::hmac;

const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// 160 random bits in base32.
pub fn secret() -> String {
    let mut raw = [0u8; 32];
    getrandom::fill(&mut raw).expect("system randomness is available");
    raw.iter()
        .map(|b| ALPHABET[(b & 31) as usize] as char)
        .collect()
}

fn decode(secret: &str) -> Option<Vec<u8>> {
    let (mut bits, mut count, mut out) = (0u32, 0, Vec::new());
    for c in secret.bytes() {
        bits = bits << 5 | ALPHABET.iter().position(|a| *a == c)? as u32;
        count += 5;
        if count >= 8 {
            count -= 8;
            out.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    Some(out)
}

fn code(key: &[u8], step: i64) -> String {
    let key = hmac::Key::new(hmac::HMAC_SHA1_FOR_LEGACY_USE_ONLY, key);
    let mac = hmac::sign(&key, &step.to_be_bytes());
    let mac = mac.as_ref();
    let at = (mac[19] & 15) as usize;
    let number = u32::from_be_bytes([mac[at] & 0x7f, mac[at + 1], mac[at + 2], mac[at + 3]]);
    format!("{:06}", number % 1_000_000)
}

/// The time step a code belongs to. Accepts the previous and next code for clocks that are off.
pub fn check(secret: &str, given: &str, now: i64) -> Option<i64> {
    let key = decode(secret)?;
    let given: String = given.chars().filter(|c| !c.is_whitespace()).collect();
    let step = now / 30_000;
    (step - 1..=step + 1).find(|s| crypto::constant_eq(code(&key, *s).as_bytes(), given.as_bytes()))
}

/// Checks a code or recovery code at sign-in and uses it up.
pub fn accept(ctx: &Ctx, user: &User, given: &str) -> Result<bool> {
    let Some(sealed) = &user.totp_enc else {
        return Ok(true);
    };
    if let Some(step) = check(&ctx.vault.unseal(sealed)?, given, crate::util::now()) {
        // The condition makes this atomic: of two sign-ins with the same code, one wins.
        let used = ctx.db.exec(
            "UPDATE users SET totp_step=?2 WHERE id=?1 AND totp_step<?2",
            rusqlite::params![user.id, step],
        )?;
        return Ok(used == 1);
    }
    let hash = crypto::sha256_hex(given.trim().to_lowercase());
    let used = ctx.db.exec(
        "UPDATE users SET recovery_codes=(SELECT json_group_array(value) FROM json_each(recovery_codes) WHERE value<>?2)
         WHERE id=?1 AND EXISTS (SELECT 1 FROM json_each(recovery_codes) WHERE value=?2)",
        [&user.id, &hash],
    )?;
    Ok(used == 1)
}

pub fn uri(secret: &str, email: &str) -> String {
    format!(
        "otpauth://totp/Hosty:{}?secret={secret}&issuer=Hosty",
        crate::docker::encode(email)
    )
}

/// A QR code as its width in modules and an SVG path.
pub fn qr(text: &str) -> Result<(i32, String)> {
    let qr = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium)
        .map_err(|e| anyhow!("making the QR code: {e}"))?;
    let mut path = String::new();
    for y in 0..qr.size() {
        for x in (0..qr.size()).filter(|x| qr.get_module(*x, y)) {
            path += &format!("M{x} {y}h1v1h-1z");
        }
    }
    Ok((qr.size(), path))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_the_rfc() {
        let key = decode("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ").unwrap();
        assert_eq!(key, b"12345678901234567890");
        assert_eq!(code(&key, 59 / 30), "287082");
        assert_eq!(code(&key, 1_111_111_109 / 30), "081804");
        assert_eq!(code(&key, 20_000_000_000 / 30), "353130");
    }

    #[test]
    fn tolerates_one_step() {
        let s = secret();
        let now = 1_700_000_000_000;
        let given = code(&decode(&s).unwrap(), now / 30_000);
        assert_eq!(check(&s, &given, now), Some(now / 30_000));
        assert!(check(
            &s,
            &format!(" {} {}", &given[..3], &given[3..]),
            now + 30_000
        )
        .is_some());
        assert_eq!(check(&s, &given, now + 90_000), None);
        assert_eq!(check(&s, "", now), None);
    }
}
