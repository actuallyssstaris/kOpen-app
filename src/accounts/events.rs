// Audit log for admins, and notices for each user.

use std::{
    collections::HashMap,
    fs,
    io::Write,
    sync::{Mutex, OnceLock},
};

use axum::{http::StatusCode, response::{IntoResponse, Response}, routing::{get, post}, Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{current, data_dir, now};

const KEEP_NOTICES: usize = 50;

/// Records what an admin or the system did. One JSON line per event.
pub fn audit(action: &str, detail: &str) {
    let who = current().and_then(|w| super::find(&w.id)).map(|u| u.username).unwrap_or_else(|| "-".into());
    let line = json!({ "t": now(), "who": who, "action": action, "detail": detail }).to_string();
    let _ = fs::create_dir_all(data_dir());
    if let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(data_dir().join("audit.log")) {
        let _ = writeln!(file, "{line}");
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Notice {
    pub t: u64,
    pub text: String,
    #[serde(default)]
    pub read: bool,
}

type Notices = HashMap<String, Vec<Notice>>;

fn notices() -> std::sync::MutexGuard<'static, Notices> {
    static N: OnceLock<Mutex<Notices>> = OnceLock::new();
    N.get_or_init(|| {
        Mutex::new(
            fs::read(data_dir().join("notices.json"))
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default(),
        )
    })
    .lock()
    .unwrap_or_else(|p| p.into_inner())
}

fn save(map: &Notices) {
    if let Ok(bytes) = serde_json::to_vec(map) {
        let path = data_dir().join("notices.json");
        let tmp = path.with_extension("tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

pub fn notify(user: &str, text: &str) {
    let mut map = notices();
    let list = map.entry(user.to_string()).or_default();
    list.insert(0, Notice { t: now(), text: text.to_string(), read: false });
    list.truncate(KEEP_NOTICES);
    save(&map);
}

pub fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new()
        .route("/api/me/notices", get(mine))
        .route("/api/me/notices/read", post(read_all))
        .route("/api/admin/audit", get(log))
}

async fn mine() -> Response {
    let Some(who) = current() else { return StatusCode::UNAUTHORIZED.into_response() };
    Json(notices().get(&who.id).cloned().unwrap_or_default()).into_response()
}

async fn read_all() -> Response {
    let Some(who) = current() else { return StatusCode::UNAUTHORIZED.into_response() };
    let mut map = notices();
    if let Some(list) = map.get_mut(&who.id) {
        list.iter_mut().for_each(|n| n.read = true);
        save(&map);
    }
    StatusCode::NO_CONTENT.into_response()
}

#[derive(Deserialize, Serialize)]
struct Entry {
    t: u64,
    who: String,
    action: String,
    detail: String,
}

async fn log() -> Response {
    if !current().is_some_and(|w| w.admin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let text = fs::read_to_string(data_dir().join("audit.log")).unwrap_or_default();
    let mut entries: Vec<Entry> = text.lines().rev().take(200).filter_map(|l| serde_json::from_str(l).ok()).collect();
    entries.truncate(200);
    Json(entries).into_response()
}
