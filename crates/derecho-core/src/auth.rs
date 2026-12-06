use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use argon2::Argon2;
use argon2::password_hash::rand_core::{OsRng, RngCore};
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use sha2::{Digest, Sha256};

pub const KV_ADMIN_PASSWORD_HASH: &str = "admin_password_hash";

/// Manages the effective dashboard password hash (`server.toml` hard-wins over SQLite `kv_settings`)
/// plus short-lived, single-use setup link codes minted via MCP or CLI.
pub struct PasswordStore {
    toml_hash: Option<String>,
    db_hash: RwLock<Option<String>>,
    setup_codes: Mutex<HashMap<String, Instant>>,
}

impl PasswordStore {
    pub fn new(toml_hash: Option<String>, db_hash: Option<String>) -> Self {
        let toml_hash = toml_hash.filter(|s| !s.is_empty());
        let db_hash = db_hash.filter(|s| !s.is_empty());
        Self {
            toml_hash,
            db_hash: RwLock::new(db_hash),
            setup_codes: Mutex::new(HashMap::new()),
        }
    }

    pub fn is_toml_owned(&self) -> bool {
        self.toml_hash.is_some()
    }

    pub fn effective_hash(&self) -> Option<String> {
        if let Some(ref h) = self.toml_hash {
            return Some(h.clone());
        }
        self.db_hash
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_db_hash(&self, hash: String) {
        let mut guard = self.db_hash.write().unwrap_or_else(|e| e.into_inner());
        *guard = if hash.is_empty() { None } else { Some(hash) };
    }

    /// Mint a single-use, time-bounded setup code (returns Err if `server.toml` owns the password).
    pub fn create_setup_code(&self, ttl: Duration) -> Result<String, &'static str> {
        if self.is_toml_owned() {
            return Err("admin_password_hash is managed by server.toml (read-only at runtime)");
        }
        let now = Instant::now();
        let mut bytes = [0u8; 32];
        OsRng.fill_bytes(&mut bytes);
        let code = hex::encode(bytes);

        let mut map = self.setup_codes.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, exp| *exp > now);
        if map.len() >= 16
            && let Some(oldest) = map
                .iter()
                .min_by_key(|(_, exp)| *exp)
                .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
        map.insert(code.clone(), now + ttl);
        Ok(code)
    }

    /// Check if a setup code is currently valid without consuming it (for `GET /setup-password`).
    pub fn peek_setup_code(&self, code: &str) -> bool {
        if self.is_toml_owned() || code.is_empty() {
            return false;
        }
        let now = Instant::now();
        let mut map = self.setup_codes.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, exp| *exp > now);
        map.keys()
            .any(|k| constant_time_eq(k.as_bytes(), code.as_bytes()))
    }

    /// Atomically consume a valid setup code (single-use).
    pub fn consume_setup_code(&self, code: &str) -> bool {
        if self.is_toml_owned() || code.is_empty() {
            return false;
        }
        let now = Instant::now();
        let mut map = self.setup_codes.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, exp| *exp > now);
        let matched = map
            .keys()
            .find(|k| constant_time_eq(k.as_bytes(), code.as_bytes()))
            .cloned();
        if let Some(k) = matched {
            map.remove(&k);
            true
        } else {
            false
        }
    }
}

/// Hash a plaintext password into a PHC-formatted Argon2id string (`$argon2id$...`).
pub fn hash_password(password: &str) -> Result<String, String> {
    if password.is_empty() {
        return Err("password must not be empty".to_string());
    }
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| format!("failed to hash password: {e}"))
}

/// Validate that a configured `admin_password_hash` is a complete, parseable Argon2 PHC string.
pub fn validate_password_hash(phc_hash: &str) -> Result<(), String> {
    let parsed =
        PasswordHash::new(phc_hash).map_err(|e| format!("invalid admin_password_hash: {e}"))?;
    let alg = parsed.algorithm.as_str();
    if alg != "argon2id" && alg != "argon2i" && alg != "argon2d" {
        return Err(format!(
            "unsupported admin_password_hash algorithm '{alg}' (expected argon2id)"
        ));
    }
    if parsed.salt.is_none() || parsed.hash.is_none() {
        return Err("admin_password_hash is missing salt or hash output".to_string());
    }
    argon2::Params::try_from(&parsed)
        .map_err(|e| format!("invalid admin_password_hash parameters: {e}"))?;
    Ok(())
}

/// Verify a plaintext password against a stored Argon2 PHC string.
pub fn verify_password(password: &str, phc_hash: &str) -> bool {
    if password.is_empty() || phc_hash.is_empty() {
        return false;
    }
    let Ok(parsed) = PasswordHash::new(phc_hash) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}

/// Constant-time byte-slice comparison with compiler optimization barrier.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= std::hint::black_box(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

/// Derive a deterministic 32-byte HMAC signing key from configured admin credentials.
/// Rotating either `admin_token` or `admin_password_hash` invalidates all existing sessions.
pub fn derive_session_key(admin_token: &str, admin_password_hash: &str) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"derecho-session-v1\0");
    hasher.update((admin_token.len() as u64).to_le_bytes());
    hasher.update(admin_token.as_bytes());
    hasher.update((admin_password_hash.len() as u64).to_le_bytes());
    hasher.update(admin_password_hash.as_bytes());
    hasher.finalize().into()
}

fn hmac_sha256(key: &[u8; 32], msg: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for (i, &b) in key.iter().enumerate() {
        ipad[i] ^= b;
        opad[i] ^= b;
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(msg);
    let inner_digest = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_digest);
    outer.finalize().into()
}

/// Create a signed session cookie payload (`<exp_unix>.<hex_sig>`).
pub fn sign_session_cookie(signing_key: &[u8; 32], exp_unix: i64) -> String {
    let payload = exp_unix.to_string();
    let sig = hmac_sha256(signing_key, payload.as_bytes());
    format!("{payload}.{}", hex::encode(sig))
}

/// Verify a signed session cookie payload against `signing_key` and current timestamp.
pub fn verify_session_cookie(signing_key: &[u8; 32], cookie_val: &str, now_unix: i64) -> bool {
    let Some((exp_str, sig_hex)) = cookie_val.split_once('.') else {
        return false;
    };
    let Ok(exp_unix) = exp_str.parse::<i64>() else {
        return false;
    };
    if exp_unix <= now_unix {
        return false;
    }
    let Ok(provided_sig) = hex::decode(sig_hex) else {
        return false;
    };
    let expected_sig = hmac_sha256(signing_key, exp_str.as_bytes());
    constant_time_eq(&provided_sig, &expected_sig)
}

/// In-memory sliding-window failed-login rate limiter per client IP.
pub struct LoginRateLimiter {
    window: Duration,
    max_failures: usize,
    entries: Mutex<HashMap<IpAddr, Vec<Instant>>>,
}

impl LoginRateLimiter {
    pub fn new(max_failures: usize, window: Duration) -> Self {
        Self {
            window,
            max_failures,
            entries: Mutex::new(HashMap::new()),
        }
    }

    /// Atomically checks if `ip` is rate-limited and records an attempt if allowed.
    /// Returns `true` if allowed, `false` if rate-limited. Call `clear(ip)` on auth success.
    pub fn check_and_record_attempt(&self, ip: IpAddr) -> bool {
        const MAX_TRACKED_IPS: usize = 4096;
        let now = Instant::now();
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&ip) && map.len() >= MAX_TRACKED_IPS {
            map.retain(|_, times| {
                times.retain(|t| now.duration_since(*t) < self.window);
                !times.is_empty()
            });
            if map.len() >= MAX_TRACKED_IPS
                && let Some(oldest_ip) = map
                    .iter()
                    .min_by_key(|(_, times)| times.last().copied().unwrap_or(now))
                    .map(|(k, _)| *k)
            {
                map.remove(&oldest_ip);
            }
        }
        let times = map.entry(ip).or_default();
        times.retain(|t| now.duration_since(*t) < self.window);
        if times.len() >= self.max_failures {
            return false;
        }
        times.push(now);
        true
    }

    pub fn clear(&self, ip: IpAddr) {
        let mut map = self.entries.lock().unwrap_or_else(|e| e.into_inner());
        map.remove(&ip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn argon2_hash_and_verify_roundtrip() {
        let hash = hash_password("correct-horse-battery-staple").unwrap();
        assert!(hash.starts_with("$argon2id$"));
        assert!(validate_password_hash(&hash).is_ok());
        assert!(verify_password("correct-horse-battery-staple", &hash));
        assert!(!verify_password("wrong-password", &hash));
        assert!(!verify_password("", &hash));
    }

    #[test]
    fn invalid_hash_is_rejected() {
        assert!(validate_password_hash("plaintext").is_err());
        assert!(validate_password_hash("$argon2id$").is_err());
        assert!(validate_password_hash("$argon2id$v=19$m=19456,t=2,p=1").is_err());
        assert!(!verify_password("plaintext", "plaintext"));
    }

    #[test]
    fn signed_session_cookie_lifecycle() {
        let key = derive_session_key("tok1", "$argon2id$hash1");
        let cookie = sign_session_cookie(&key, 2000);
        assert!(verify_session_cookie(&key, &cookie, 1500));
        // Expired
        assert!(!verify_session_cookie(&key, &cookie, 2000));
        assert!(!verify_session_cookie(&key, &cookie, 2500));
        // Tampered
        assert!(!verify_session_cookie(&key, &format!("{cookie}00"), 1500));
        // Rotated key invalidates old session
        let rotated = derive_session_key("tok1", "$argon2id$hash2");
        assert!(!verify_session_cookie(&rotated, &cookie, 1500));
    }

    #[test]
    fn rate_limiter_blocks_after_max_failures() {
        let rl = LoginRateLimiter::new(3, Duration::from_secs(60));
        let ip: IpAddr = "203.0.113.10".parse().unwrap();
        assert!(rl.check_and_record_attempt(ip));
        assert!(rl.check_and_record_attempt(ip));
        assert!(rl.check_and_record_attempt(ip));
        assert!(!rl.check_and_record_attempt(ip));
        rl.clear(ip);
        assert!(rl.check_and_record_attempt(ip));
    }
}
