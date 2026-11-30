//! WebUI 可选密码鉴权与 HttpOnly Cookie 会话管理。

use axum::http::HeaderMap;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const SESSION_COOKIE: &str = "bdms_session";
const SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 3600);

pub struct AuthManager {
    password: Option<String>,
    sessions: Mutex<HashMap<String, Instant>>,
}

impl AuthManager {
    pub fn new(password: Option<String>) -> Self {
        let cleaned = password.and_then(|p| {
            let t = p.trim().to_string();
            if t.is_empty() {
                None
            } else {
                Some(t)
            }
        });
        Self {
            password: cleaned,
            sessions: Mutex::new(HashMap::new()),
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.password.is_some()
    }

    /// 常数时间比较密码，防止时序侧信道。
    pub fn verify_password(&self, candidate: &str) -> bool {
        let Some(ref expected) = self.password else {
            return true;
        };
        constant_time_eq(expected.as_bytes(), candidate.as_bytes())
    }

    pub fn create_session(&self) -> String {
        let token = generate_token();
        if let Ok(mut map) = self.sessions.lock() {
            let now = Instant::now();
            map.retain(|_, exp| *exp > now);
            if map.len() > 256 {
                map.clear();
            }
            map.insert(token.clone(), now + SESSION_TTL);
        }
        token
    }

    pub fn revoke_session(&self, token: &str) {
        if let Ok(mut map) = self.sessions.lock() {
            map.remove(token);
        }
    }

    pub fn is_authorized(&self, headers: &HeaderMap) -> bool {
        if !self.is_enabled() {
            return true;
        }
        let Some(tok) = extract_session_token(headers) else {
            return false;
        };
        if let Ok(mut map) = self.sessions.lock() {
            if let Some(&exp) = map.get(&tok) {
                if exp > Instant::now() {
                    return true;
                }
                map.remove(&tok);
            }
        }
        false
    }
}

pub fn extract_session_token(headers: &HeaderMap) -> Option<String> {
    if let Some(auth) = headers.get("authorization").and_then(|v| v.to_str().ok()) {
        if let Some(tok) = auth.strip_prefix("Bearer ").map(str::trim) {
            if !tok.is_empty() {
                return Some(tok.to_string());
            }
        }
    }
    let raw = headers.get("cookie")?.to_str().ok()?;
    for part in raw.split(';') {
        let kv = part.trim();
        if let Some(v) = kv.strip_prefix(&format!("{SESSION_COOKIE}=")) {
            let t = v.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let max_len = a.len().max(b.len());
    let mut diff = (a.len() ^ b.len()) as u8;
    for i in 0..max_len {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= x ^ y;
    }
    diff == 0
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

fn generate_token() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x1234_5678);
    let pid = std::process::id() as u64;
    let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
    let stack_addr = (&seq as *const u64) as u64;

    let mut s = nanos ^ (pid.rotate_left(17)) ^ (seq.wrapping_mul(0xD1B5_4A32_D192_ED03)) ^ stack_addr;
    let mut out = String::with_capacity(64);
    for _ in 0..4 {
        s = splitmix64(s);
        out.push_str(&format!("{s:016x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn auth_session_lifecycle_works() {
        let auth = AuthManager::new(Some("secret-pass".into()));
        assert!(auth.is_enabled());
        assert!(!auth.verify_password("wrong"));
        assert!(auth.verify_password("secret-pass"));

        let empty = HeaderMap::new();
        assert!(!auth.is_authorized(&empty));

        let tok = auth.create_session();
        assert_eq!(tok.len(), 64);

        let mut hdr = HeaderMap::new();
        hdr.insert(
            "cookie",
            HeaderValue::from_str(&format!("{SESSION_COOKIE}={tok}")).unwrap(),
        );
        assert!(auth.is_authorized(&hdr));

        auth.revoke_session(&tok);
        assert!(!auth.is_authorized(&hdr));
    }

    #[test]
    fn disabled_auth_allows_all() {
        let auth = AuthManager::new(None);
        assert!(!auth.is_enabled());
        assert!(auth.is_authorized(&HeaderMap::new()));
    }
}
