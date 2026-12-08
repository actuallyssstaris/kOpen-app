// Health checks: a bare "ok" for load balancers and Docker, and a fuller
// report for admins. Data migrations run once at start-up.

use std::{
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::Instant,
};

use axum::{extract::State, http::StatusCode, response::{IntoResponse, Response}, routing::get, Json, Router};
use serde_json::json;

use super::models::LibraryState;
use crate::accounts;

static STARTED: OnceLock<Instant> = OnceLock::new();

pub fn router() -> Router<Arc<Mutex<LibraryState>>> {
    STARTED.get_or_init(Instant::now);
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/api/admin/health", get(report))
}

fn dir_size(path: &Path) -> u64 {
    walkdir::WalkDir::new(path).into_iter().filter_map(Result::ok)
        .filter_map(|e| e.metadata().ok()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}

async fn report(State(library): State<Arc<Mutex<LibraryState>>>) -> Response {
    if !accounts::current().is_some_and(|w| w.admin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let (path, books, version) = {
        let s = library.lock().unwrap_or_else(|p| p.into_inner());
        (s.path.clone(), s.books.len(), s.version)
    };
    let users = accounts::lock().users.len();
    let (library_bytes, data_bytes) = accounts::blocking(move || (dir_size(Path::new(&path)), dir_size(&accounts::data_dir())))
        .await
        .unwrap_or((0, 0));
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "uptime": STARTED.get().map(|s| s.elapsed().as_secs()).unwrap_or(0),
        "books": books, "library_version": version, "users": users,
        "library_mb": library_bytes / 1_048_576, "data_mb": data_bytes / 1_048_576,
        "mail": accounts::mail::enabled(), "kcc": crate::drop::kcc_available(),
        "data_format": DATA_FORMAT,
    }))
    .into_response()
}

/// The layout of files on disk. Bump it and add a step to `migrate` whenever
/// something moves.
pub const DATA_FORMAT: u32 = 2;

/// Bring an older data folder and library up to date. Safe to run every start.
pub fn migrate(library_path: &str) {
    let marker = accounts::data_dir().join("format");
    let found: u32 = std::fs::read_to_string(&marker).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(1);
    if found >= DATA_FORMAT {
        return;
    }
    // 2: per-library folders lost their old project name.
    for (old, new) in [(".kobink-progress", super::progress::DIR), (".kobink-trash", super::models::TRASH)] {
        let (from, to) = (Path::new(library_path).join(old), Path::new(library_path).join(new));
        if from.is_dir() && !to.exists() {
            match std::fs::rename(&from, &to) {
                Ok(()) => tracing::info!("moved {} to {}", from.display(), to.display()),
                Err(e) => tracing::warn!("could not move {}: {e}", from.display()),
            }
        }
    }
    let _ = std::fs::create_dir_all(accounts::data_dir());
    if std::fs::write(&marker, DATA_FORMAT.to_string()).is_ok() {
        tracing::info!("data format {found} -> {DATA_FORMAT}");
    }
}
