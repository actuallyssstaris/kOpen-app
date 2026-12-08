// Browser sessions. The cookie holds 256 random bits; we only keep its sha256.

use std::{
    collections::HashMap,
    fs,
    net::SocketAddr,
    sync::{Mutex, MutexGuard, OnceLock},
};

use axum::{
    extract::Request,
    http::{header, HeaderMap, Method},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{data_dir, now, private_write, random_hex, Who};

pub const COOKIE: &str = "kopen";
const AGE: u64 = 30 * 24 * 60 * 60;
const TOUCH_EVERY: u64 = 10 * 60;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Session {
    /// Short id shown in the UI; not the secret.
    pub id: String,
    pub user: String,
    pub created: u64,
    pub seen: u64,
    pub expires: u64,
    #[serde(default)]
    pub ip: String,
    #[serde(default)]
    pub agent: String,
}

type Sessions = HashMap<String, Session>;

fn file() -> std::path::PathBuf {
    data_dir().join("sessions.json")
}

fn all() -> MutexGuard<'static, Sessions> {
    static ALL: OnceLock<Mutex<Sessions>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut map: Sessions = fs::read(file())
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let t = now();
        map.retain(|_, s| s.expires > t);
        Mutex::new(map)
    })
    .lock()
    .unwrap_or_else(|p| p.into_inner())
}

fn save(map: &Sessions) {
    let path = file();
    let _ = fs::create_dir_all(data_dir());
    let tmp = path.with_extension("tmp");
    if let Ok(bytes) = serde_json::to_vec(map) {
        if private_write(&tmp, &bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

fn digest(secret: &str) -> String {
    Sha256::digest(secret.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn equal(left: &str, right: &str) -> bool {
    let (left, right) = (left.as_bytes(), right.as_bytes());
    left.len() == right.len()
        && left.iter().zip(right).fold(0u8, |d, (a, b)| d | (a ^ b)) == 0
}

pub fn cookie_value(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|pair| pair.split_once('='))
        .find(|(n, _)| n.trim() == name)
        .map(|(_, v)| v.trim().to_string())
}

fn secure() -> &'static str {
    if crate::auth::public_base().starts_with("https://") {
        "; Secure"
    } else {
        ""
    }
}

pub fn set_cookie(name: &str, value: &str, age: u64) -> String {
    format!("{name}={value}; Path=/; HttpOnly; SameSite=Lax; Max-Age={age}{}", secure())
}

pub fn clear_cookie(name: &str) -> String {
    format!("{name}=; Path=/; HttpOnly; SameSite=Lax; Max-Age=0{}", secure())
}

/// Starts a session and returns the Set-Cookie value.
pub fn start(user: &str, headers: &HeaderMap, ip: &str) -> String {
    let secret = random_hex(2);
    let t = now();
    let agent: String = headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .chars()
        .take(160)
        .collect();

    let mut map = all();
    map.retain(|_, s| s.expires > t);
    map.insert(
        digest(&secret),
        Session {
            id: random_hex(1)[..12].to_string(),
            user: user.to_string(),
            created: t,
            seen: t,
            expires: t + AGE,
            ip: ip.to_string(),
            agent,
        },
    );
    save(&map);

    set_cookie(COOKIE, &secret, AGE)
}

fn lookup(headers: &HeaderMap) -> Option<Session> {
    let secret = cookie_value(headers, COOKIE)?;
    if secret.len() != 64 {
        return None;
    }
    let key = digest(&secret);
    let t = now();
    let mut map = all();
    let session = map.get_mut(&key)?;

    if session.expires <= t {
        map.remove(&key);
        save(&map);
        return None;
    }

    if t - session.seen > TOUCH_EVERY {
        session.seen = t;
        session.expires = t + AGE;
        let out = session.clone();
        save(&map);
        return Some(out);
    }

    Some(session.clone())
}

pub fn who(headers: &HeaderMap) -> Option<Who> {
    lookup(headers).and_then(|s| super::who_of(&s.user))
}

/// Id of the session this request uses.
pub fn current_id(headers: &HeaderMap) -> Option<String> {
    lookup(headers).map(|s| s.id)
}

pub fn end(headers: &HeaderMap) {
    if let Some(secret) = cookie_value(headers, COOKIE) {
        let mut map = all();
        if map.remove(&digest(&secret)).is_some() {
            save(&map);
        }
    }
}

pub fn list(user: &str) -> Vec<Session> {
    let t = now();
    let mut out: Vec<Session> = all()
        .values()
        .filter(|s| s.user == user && s.expires > t)
        .cloned()
        .collect();
    out.sort_by(|a, b| b.seen.cmp(&a.seen));
    out
}

pub fn revoke(user: &str, id: &str) -> bool {
    let mut map = all();
    let before = map.len();
    map.retain(|_, s| !(s.user == user && s.id == id));
    let gone = map.len() != before;
    if gone {
        save(&map);
    }
    gone
}

/// Ends every session of a user, except `keep` if given.
pub fn revoke_all(user: &str, keep: Option<&str>) {
    let mut map = all();
    map.retain(|_, s| s.user != user || Some(s.id.as_str()) == keep);
    save(&map);
}

pub fn client_ip(request_headers: &HeaderMap, peer: Option<SocketAddr>) -> String {
    if std::env::var("TRUST_PROXY").is_ok_and(|v| v == "1" || v == "true") {
        if let Some(forwarded) = request_headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
        {
            return forwarded.trim().to_string();
        }
    }
    peer.map(|p| p.ip().to_string()).unwrap_or_default()
}

/// Cookie-authenticated writes must come from our own pages.
pub fn same_origin(request: &Request) -> bool {
    if matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return true;
    }
    let headers = request.headers();
    if headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|site| site == "cross-site")
    {
        return false;
    }
    // "none" means the person did it themselves (typed, bookmarked, shared to the app).
    if headers.get("sec-fetch-site").and_then(|v| v.to_str().ok()) == Some("none") {
        return true;
    }
    let Some(origin) = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok()) else {
        return true;
    };
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok()).unwrap_or("");
    let origin_host = origin.split("://").nth(1).unwrap_or("");
    origin_host == host || origin == crate::auth::public_base()
}

// Failed sign-ins, per IP and per username, in 15 minute windows.

const WINDOW: u64 = 15 * 60;
const PER_USER: u32 = 5;
const PER_IP: u32 = 20;

fn failures() -> MutexGuard<'static, HashMap<String, (u32, u64)>> {
    static FAILS: OnceLock<Mutex<HashMap<String, (u32, u64)>>> = OnceLock::new();
    FAILS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|p| p.into_inner())
}

fn count(map: &HashMap<String, (u32, u64)>, key: &str) -> u32 {
    map.get(key)
        .filter(|(_, start)| now() - start < WINDOW)
        .map(|(n, _)| *n)
        .unwrap_or(0)
}

pub fn throttled(ip: &str, user: &str) -> bool {
    let map = failures();
    count(&map, &format!("ip:{ip}")) >= PER_IP || count(&map, &format!("user:{user}")) >= PER_USER
}

pub fn failed(ip: &str, user: &str) {
    let mut map = failures();
    let t = now();
    map.retain(|_, (_, start)| t - *start < WINDOW);
    for key in [format!("ip:{ip}"), format!("user:{user}")] {
        let entry = map.entry(key).or_insert((0, t));
        entry.0 += 1;
    }
}

pub fn succeeded(user: &str) {
    failures().remove(&format!("user:{user}"));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn throttles() {
        for _ in 0..PER_USER {
            failed("1.2.3.4", "throttle-test");
        }
        assert!(throttled("9.9.9.9", "throttle-test"));
        succeeded("throttle-test");
        assert!(!throttled("9.9.9.9", "throttle-test"));
    }

    #[test]
    fn compares() {
        assert!(equal("abc", "abc"));
        assert!(!equal("abc", "abd"));
        assert!(!equal("abc", "ab"));
    }
}
