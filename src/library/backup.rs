// Backups for admins (everything except the books themselves) and a data
// export for each person (their progress, ratings, collections and wishes).

use std::{
    io::{Cursor, Write},
    path::Path as FsPath,
    sync::{Arc, Mutex},
};

use axum::{
    extract::State,
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde_json::json;
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;

use super::{models::LibraryState, progress};
use crate::{
    accounts::{self, data_dir},
    kobo::{reviews, tags},
};

pub fn router() -> Router<Arc<Mutex<LibraryState>>> {
    Router::new()
        .route("/api/admin/backup", get(backup))
        .route("/api/me/export", get(export))
}

fn stamp() -> String {
    chrono::Local::now().format("%Y-%m-%d").to_string()
}

/// Files worth keeping. Sessions and the cover cache are left out: one is
/// sign-ins that should not move, the other is rebuilt on demand.
fn wanted(relative: &FsPath) -> bool {
    let first = relative.components().next().map(|c| c.as_os_str().to_string_lossy().into_owned());
    !matches!(first.as_deref(), Some("covers" | "sessions.json" | "tmp"))
        && relative.extension().is_none_or(|e| e != "tmp")
}

fn add_tree(zip: &mut zip::ZipWriter<Cursor<Vec<u8>>>, root: &FsPath, prefix: &str, filter: bool) -> zip::result::ZipResult<()> {
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for entry in WalkDir::new(root).into_iter().flatten() {
        if !entry.file_type().is_file() {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(root) else {
            continue;
        };
        if filter && !wanted(relative) {
            continue;
        }
        let Ok(bytes) = std::fs::read(entry.path()) else {
            continue;
        };
        let name = format!("{prefix}{}", relative.to_string_lossy().replace('\\', "/"));
        zip.start_file(name, options)?;
        zip.write_all(&bytes)?;
    }
    Ok(())
}

async fn backup(State(library): State<Arc<Mutex<LibraryState>>>) -> Response {
    if !accounts::current().is_some_and(|w| w.admin) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let library_path = library.lock().unwrap_or_else(|p| p.into_inner()).path.clone();

    let made = tokio::task::spawn_blocking(move || -> zip::result::ZipResult<Vec<u8>> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        add_tree(&mut zip, &data_dir(), "data/", true)?;
        add_tree(&mut zip, &FsPath::new(&library_path).join(progress::DIR), "progress/", false)?;
        zip.start_file("README.txt", SimpleFileOptions::default())?;
        zip.write_all(
            b"kOpen backup. Books are not included: back up the library folder on its own.\n\
              To restore: stop kOpen, copy data/ into DATA_DIR and progress/ into\n\
              <library>/.kopen-progress, then start kOpen again.\n",
        )?;
        Ok(zip.finish()?.into_inner())
    })
    .await;

    match made {
        Ok(Ok(bytes)) => {
            accounts::events::audit("downloaded backup", &format!("{} KB", bytes.len() / 1024));
            (
                [
                    (header::CONTENT_TYPE, "application/zip".to_string()),
                    (
                        header::CONTENT_DISPOSITION,
                        format!("attachment; filename=\"kopen-backup-{}.zip\"", stamp()),
                    ),
                ],
                bytes,
            )
                .into_response()
        }
        _ => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn export(State(library): State<Arc<Mutex<LibraryState>>>) -> Response {
    let Some(me) = accounts::current() else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let (library_path, books) = {
        let state = library.lock().unwrap_or_else(|p| p.into_inner());
        (state.path.clone(), super::owners::filter(&state.books))
    };
    let states = progress::snapshot(&library_path);

    let reading: Vec<_> = books
        .iter()
        .filter_map(|b| {
            let id = b.id.to_string();
            let p = states.get(&id);
            let r = reviews::get(&id);
            if p.is_none() && r.is_none() {
                return None;
            }
            Some(json!({
                "title": b.title,
                "author": b.author,
                "percent": p.map(|p| p.percent),
                "status": p.map(|p| p.status.clone()),
                "updated": p.map(|p| p.updated),
                "rating": r.as_ref().and_then(|r| r.rating),
                "review_title": r.as_ref().map(|r| r.title.clone()),
                "review": r.as_ref().map(|r| r.body.clone()),
            }))
        })
        .collect();

    let title_of = |id: &str| books.iter().find(|b| b.id.to_string() == id).map(|b| b.title.clone());
    let collections: Vec<_> = tags::list()
        .into_iter()
        .map(|t| json!({ "name": t.name, "books": t.items.iter().filter_map(|i| title_of(i)).collect::<Vec<_>>() }))
        .collect();

    let user = accounts::find(&me.id);
    let body = json!({
        "exported": chrono::Local::now().to_rfc3339(),
        "username": user.as_ref().map(|u| u.username.clone()),
        "display": user.as_ref().map(|u| u.display.clone()),
        "reading": reading,
        "collections": collections,
        "wishlist": super::wishlist::of(&me.id),
        "lending": super::lending::of(&me.id),
    });
    (
        [(
            header::CONTENT_DISPOSITION,
            format!("attachment; filename=\"kopen-my-data-{}.json\"", stamp()),
        )],
        Json(body),
    )
        .into_response()
}
