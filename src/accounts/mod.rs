// People who use this server. Each one has a sync token for their Kobo,
// a password, optional 2FA and optional linked sign-ins.

pub mod events;
pub mod limits;
pub mod mail;
pub mod reset;
pub mod oauth;
pub mod session;
pub mod totp;
pub mod web;

use std::{
    fs,
    path::PathBuf,
    sync::{Mutex, MutexGuard, OnceLock},
};

use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use axum::{
    extract::Request,
    http::{StatusCode, Uri},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Serialize};
use tracing::{info, warn};
use uuid::Uuid;

/// Internal prefix that `/{token}/...` is rewritten to.
pub const INNER: &str = "/_";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Admin,
    Member,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct User {
    pub id: String,
    pub username: String,
    #[serde(default)]
    pub display: String,
    pub role: Role,
    #[serde(default)]
    pub hash: String,
    #[serde(default)]
    pub totp: Option<String>,
    /// sha256 of unused 2FA recovery codes.
    #[serde(default)]
    pub recovery: Vec<String>,
    pub token: String,
    #[serde(default)]
    pub disabled: bool,
    /// "github:123", "oidc:subject"
    #[serde(default)]
    pub logins: Vec<String>,
    /// The first admin keeps the data paths from before accounts existed.
    #[serde(default)]
    pub legacy: bool,
    /// Overrides the server-wide upload limit.
    #[serde(default)]
    pub quota_mb: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub email: Option<String>,
    #[serde(default)]
    pub created: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Invite {
    pub code: String,
    pub role: Role,
    pub expires: u64,
    pub by: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Providers {
    #[serde(default)]
    pub oidc: bool,
    #[serde(default)]
    pub github: bool,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Book {
    #[serde(default)]
    pub users: Vec<User>,
    #[serde(default)]
    pub invites: Vec<Invite>,
    #[serde(default)]
    pub providers: Providers,
    #[serde(default)]
    pub uploads: UploadPolicy,
    /// Upload limit per member in MB, 0 for none.
    #[serde(default)]
    pub quota_mb: u64,
}

/// Who a request belongs to. Set by `gate` for the whole request.
#[derive(Debug, Clone)]
pub struct Who {
    pub id: String,
    pub token: String,
    pub admin: bool,
    pub legacy: bool,
}

impl Who {
    fn of(user: &User) -> Self {
        Who {
            id: user.id.clone(),
            token: user.token.clone(),
            admin: user.role == Role::Admin,
            legacy: user.legacy,
        }
    }
}

tokio::task_local! {
    static CURRENT: Option<Who>;
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn data_dir() -> PathBuf {
    PathBuf::from(std::env::var("DATA_DIR").unwrap_or_else(|_| "/app/data".to_string()))
}

fn file() -> PathBuf {
    data_dir().join("accounts.json")
}

/// 32 hex chars of randomness from the CSPRNG behind uuid v4.
pub fn random_hex(halves: usize) -> String {
    (0..halves).map(|_| Uuid::new_v4().simple().to_string()).collect()
}

pub fn random_bytes(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 16);
    while out.len() < len {
        out.extend_from_slice(Uuid::new_v4().as_bytes());
    }
    out.truncate(len);
    out
}

fn book() -> &'static Mutex<Book> {
    static BOOK: OnceLock<Mutex<Book>> = OnceLock::new();

    BOOK.get_or_init(|| {
        let mut book: Book = fs::read(file())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();

        if book.users.is_empty() {
            let key = crate::auth::api_key().to_string();
            book.users.push(User {
                id: random_hex(1),
                username: "admin".into(),
                display: "Admin".into(),
                role: Role::Admin,
                hash: hash(&key).unwrap_or_default(),
                totp: None,
                recovery: Vec::new(),
                token: key,
                disabled: false,
                logins: Vec::new(),
                legacy: true,
                quota_mb: None,
                email: None,
                created: now(),
            });
            info!("created user admin; sign in with the old library key as password");
            write(&book);
        }

        Mutex::new(book)
    })
}

pub fn lock() -> MutexGuard<'static, Book> {
    book().lock().unwrap_or_else(|p| p.into_inner())
}

pub fn write(book: &Book) {
    let path = file();
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    let written = serde_json::to_vec_pretty(book)
        .map_err(std::io::Error::other)
        .and_then(|bytes| private_write(&tmp, &bytes))
        .and_then(|_| fs::rename(&tmp, &path));
    if let Err(error) = written {
        warn!("cannot save accounts: {error}");
    }
}

pub fn private_write(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)?.write_all(bytes)
}

/// Change the account book and save it.
pub fn change<T>(edit: impl FnOnce(&mut Book) -> T) -> T {
    let mut book = lock();
    let out = edit(&mut book);
    write(&book);
    out
}

pub fn hash(password: &str) -> Option<String> {
    let salt = SaltString::encode_b64(&random_bytes(16)).ok()?;
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .ok()
        .map(|h| h.to_string())
}

pub fn verify(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok())
        .unwrap_or(false)
}

pub fn find(id: &str) -> Option<User> {
    lock().users.iter().find(|u| u.id == id).cloned()
}

pub fn by_name(name: &str) -> Option<User> {
    let name = name.trim().to_lowercase();
    lock().users.iter().find(|u| u.username == name).cloned()
}

fn by_token(token: &str) -> Option<Who> {
    lock()
        .users
        .iter()
        .find(|u| !u.disabled && session::equal(&u.token, token))
        .map(Who::of)
}

pub fn who_of(id: &str) -> Option<Who> {
    find(id).filter(|u| !u.disabled).map(|u| Who::of(&u))
}

pub fn valid_username(name: &str) -> bool {
    (2..=32).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c))
}

/// The person behind this request, if any.
pub fn current() -> Option<Who> {
    CURRENT.try_with(|who| who.clone()).ok().flatten()
}

/// Sync token for URLs we hand out. Falls back to the first admin.
pub fn token() -> String {
    current()
        .map(|w| w.token)
        .unwrap_or_else(|| crate::auth::api_key().to_string())
}

/// Folder name for per-user data, `None` for the legacy admin.
pub fn space() -> Option<String> {
    current().filter(|w| !w.legacy).map(|w| w.id)
}

/// Who may add books.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum UploadPolicy {
    #[default]
    Admins,
    /// Members upload; an admin approves.
    Review,
    /// Anyone signed in adds straight to the library.
    Everyone,
}

pub enum Upload {
    /// Straight into the library.
    Direct,
    /// Into the review queue.
    Queued,
}

/// What happens to a book this person uploads, if they may at all.
pub fn upload_mode() -> Option<Upload> {
    let who = current()?;
    if who.admin {
        return Some(Upload::Direct);
    }
    match lock().uploads {
        UploadPolicy::Admins => None,
        UploadPolicy::Review => Some(Upload::Queued),
        UploadPolicy::Everyone => Some(Upload::Direct),
    }
}

/// Per-user data file, like `reviews.json`. The legacy admin keeps the old place.
pub fn data_file(name: &str) -> PathBuf {
    match space() {
        Some(id) => data_dir().join("users").join(id).join(name),
        None => data_dir().join(name),
    }
}

/// Removes what a deleted user left behind.
pub fn forget(id: &str) {
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_hexdigit()) {
        return;
    }
    let _ = fs::remove_dir_all(data_dir().join("users").join(id));
    let library = std::env::var("LIBRARY_PATH").unwrap_or_else(|_| "/library".to_string());
    let _ = fs::remove_dir_all(crate::library::progress::users_dir(&library).join(id));
}

/// Cache key that tells users apart.
pub fn space_key() -> String {
    space().unwrap_or_default()
}

/// `spawn_blocking` that keeps the current user.
pub fn blocking<F, T>(work: F) -> tokio::task::JoinHandle<T>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    let who = current();
    tokio::task::spawn_blocking(move || CURRENT.sync_scope(who, work))
}

/// Works out who is asking. `/{token}/...` becomes `/_/...`;
/// anything else may carry a session cookie.
pub async fn gate(mut request: Request, next: Next) -> Response {
    let path = request.uri().path();

    if path == INNER || path.starts_with("/_/") {
        return StatusCode::NOT_FOUND.into_response();
    }

    let first = path.trim_start_matches('/').split('/').next().unwrap_or("");
    let mut who = None;

    if !first.is_empty() {
        if let Some(found) = by_token(first) {
            let rest = &request.uri().path_and_query().map(|p| p.as_str()).unwrap_or("/")[first.len() + 1..];
            if let Ok(uri) = format!("{INNER}{rest}").parse::<Uri>() {
                *request.uri_mut() = uri;
                who = Some(found);
            }
        }
    }

    if who.is_none() {
        who = session::who(request.headers());

        if who.is_some() && !session::same_origin(&request) {
            return (StatusCode::FORBIDDEN, "cross-site request refused").into_response();
        }
    }

    CURRENT.scope(who, next.run(request)).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes() {
        let h = hash("secret").unwrap();
        assert!(verify("secret", &h));
        assert!(!verify("nope", &h));
    }

    #[test]
    fn usernames() {
        assert!(valid_username("ana.b"));
        assert!(!valid_username("A"));
        assert!(!valid_username("has space"));
    }
}
