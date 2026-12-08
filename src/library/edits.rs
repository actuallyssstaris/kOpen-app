// Changes people make to a book's details, kept beside the files instead of
// rewriting the EPUB. Applied after every scan. Covers come from Open Library.

use std::{
    collections::HashMap,
    fs,
    path::{Path as FsPath, PathBuf},
    sync::{Arc, Mutex, MutexGuard, OnceLock},
};

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{
    models::{refresh, Book, BookSeries, LibraryState},
    owners,
};
use crate::accounts::{self, data_dir};

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct Edit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<f64>,
}

type Edits = HashMap<String, Edit>;

fn file() -> PathBuf {
    data_dir().join("edits.json")
}

fn all() -> MutexGuard<'static, Edits> {
    static ALL: OnceLock<Mutex<Edits>> = OnceLock::new();
    ALL.get_or_init(|| {
        Mutex::new(
            fs::read(file())
                .ok()
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default(),
        )
    })
    .lock()
    .unwrap_or_else(|p| p.into_inner())
}

fn save(map: &Edits) {
    let _ = fs::create_dir_all(data_dir());
    if let Ok(bytes) = serde_json::to_vec_pretty(map) {
        let tmp = file().with_extension("tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, file());
        }
    }
}

/// Put saved changes on top of what the EPUB says.
pub fn apply(books: &mut [Book]) {
    let map = all();
    if map.is_empty() {
        return;
    }
    for book in books {
        let Some(edit) = map.get(&*book.path.to_string_lossy()) else {
            continue;
        };
        if let Some(t) = &edit.title {
            book.title = t.clone();
        }
        if let Some(a) = &edit.author {
            book.author = a.clone();
        }
        if let Some(d) = &edit.description {
            book.description = d.clone();
        }
        if let Some(s) = &edit.series {
            let number = edit.number.or(book.series.as_ref().map(|s| s.number)).unwrap_or(0.0);
            book.series = BookSeries::new(s, number);
        } else if let (Some(n), Some(series)) = (edit.number, book.series.as_mut()) {
            series.number = n;
        }
    }
}

/// A replacement cover saved for this book, if any.
pub fn cover_file(book_id: &str) -> PathBuf {
    data_dir().join("custom-covers").join(format!("{book_id}.jpg"))
}

fn clear_cover_cache(book_id: &str) {
    let dir = std::env::var("COVER_CACHE_DIR").unwrap_or_else(|_| "/app/data/covers".to_string());
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with(&format!("{book_id}-")) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

pub fn router() -> Router<Arc<Mutex<LibraryState>>> {
    Router::new()
        .route("/api/books/{id}", put(edit).delete(remove))
        .route("/api/books/{id}/lookup", get(lookup))
        .route("/api/books/{id}/cover", post(set_cover))
}

fn find(library: &Arc<Mutex<LibraryState>>, id: &str) -> Option<Book> {
    library
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .find_book_by_id(id)
        .cloned()
}

fn trimmed(value: Option<String>, max: usize) -> Option<String> {
    value.map(|v| v.trim().chars().take(max).collect())
}

#[derive(Deserialize)]
struct EditForm {
    title: Option<String>,
    author: Option<String>,
    description: Option<String>,
    series: Option<String>,
    number: Option<f64>,
    private: Option<bool>,
}

async fn edit(
    State(library): State<Arc<Mutex<LibraryState>>>,
    Path(id): Path<String>,
    Json(form): Json<EditForm>,
) -> Response {
    let Some(book) = find(&library, &id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !owners::may_edit(&book.path) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if let Some(private) = form.private {
        if !owners::set_private(&book.path, private) {
            return (StatusCode::CONFLICT, "Only books someone uploaded can be private.").into_response();
        }
    }

    let changed = form.title.is_some()
        || form.author.is_some()
        || form.description.is_some()
        || form.series.is_some()
        || form.number.is_some();
    if changed {
        let mut map = all();
        let entry = map.entry(book.path.to_string_lossy().into_owned()).or_default();
        if let Some(t) = trimmed(form.title, 300).filter(|t| !t.is_empty()) {
            entry.title = Some(t);
        }
        if let Some(a) = trimmed(form.author, 300).filter(|a| !a.is_empty()) {
            entry.author = Some(a);
        }
        if let Some(d) = trimmed(form.description, 20_000) {
            entry.description = Some(d);
        }
        if let Some(s) = trimmed(form.series, 300) {
            entry.series = Some(s);
        }
        if let Some(n) = form.number.filter(|n| n.is_finite() && *n >= 0.0) {
            entry.number = Some(n);
        }
        save(&map);
    }
    accounts::events::audit("edited book", &book.title);
    refresh(library).await;
    StatusCode::NO_CONTENT.into_response()
}

async fn remove(State(library): State<Arc<Mutex<LibraryState>>>, Path(id): Path<String>) -> Response {
    let Some(book) = find(&library, &id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !owners::may_edit(&book.path) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let root = library.lock().unwrap_or_else(|p| p.into_inner()).path.clone();
    match super::models::retire(&root, &book.path).await {
        Ok(_) => {
            all().remove(&*book.path.to_string_lossy());
            owners::prune();
            accounts::events::audit("removed book", &book.title);
            refresh(library).await;
            StatusCode::NO_CONTENT.into_response()
        }
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

#[derive(Deserialize)]
struct LookupQuery {
    q: Option<String>,
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .user_agent("kOpen (self-hosted library)")
        .timeout(std::time::Duration::from_secs(10))
        .build()
        .unwrap_or_default()
}

/// Candidates from Open Library for this book.
async fn lookup(
    State(library): State<Arc<Mutex<LibraryState>>>,
    Path(id): Path<String>,
    Query(query): Query<LookupQuery>,
) -> Response {
    let Some(book) = find(&library, &id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let q = query
        .q
        .filter(|q| !q.trim().is_empty())
        .unwrap_or_else(|| format!("{} {}", book.title, book.author));

    match search(&q).await {
        Some(list) => Json(list).into_response(),
        None => (StatusCode::BAD_GATEWAY, "Open Library did not answer.").into_response(),
    }
}

/// Search Open Library. None when it does not answer.
pub async fn search(q: &str) -> Option<Vec<Value>> {
    let found: Value = match client()
        .get("https://openlibrary.org/search.json")
        .query(&[
            ("q", q),
            ("limit", "8"),
            ("fields", "key,title,author_name,first_publish_year,cover_i,series,first_sentence"),
        ])
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => r.json().await.unwrap_or_default(),
        _ => return None,
    };

    let list: Vec<Value> = found["docs"]
        .as_array()
        .map(|docs| {
            docs.iter()
                .map(|d| {
                    let cover = d["cover_i"].as_i64();
                    json!({
                        "title": d["title"],
                        "author": d["author_name"].as_array().map(|a| a.iter().filter_map(|n| n.as_str()).collect::<Vec<_>>().join(", ")),
                        "year": d["first_publish_year"],
                        "series": d["series"].as_array().and_then(|s| s.first()).cloned(),
                        "cover": cover.map(|c| format!("https://covers.openlibrary.org/b/id/{c}-L.jpg")),
                        "cover_id": cover,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(list)
}

#[derive(Deserialize)]
struct CoverForm {
    cover_id: i64,
}

/// Fetch an Open Library cover and use it for this book. Only cover ids are
/// accepted, never a URL, so the server cannot be pointed somewhere else.
async fn set_cover(
    State(library): State<Arc<Mutex<LibraryState>>>,
    Path(id): Path<String>,
    Json(form): Json<CoverForm>,
) -> Response {
    let Some(book) = find(&library, &id) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !owners::may_edit(&book.path) {
        return StatusCode::FORBIDDEN.into_response();
    }
    if form.cover_id <= 0 {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let url = format!("https://covers.openlibrary.org/b/id/{}-L.jpg?default=false", form.cover_id);
    let bytes = match client().get(url).send().await {
        Ok(r) if r.status().is_success() => r.bytes().await.ok(),
        _ => None,
    };
    let Some(bytes) = bytes.filter(|b| b.len() > 1000 && b.len() < 20 * 1024 * 1024) else {
        return (StatusCode::BAD_GATEWAY, "No cover there.").into_response();
    };
    if image::load_from_memory(&bytes).is_err() {
        return (StatusCode::BAD_GATEWAY, "That is not an image.").into_response();
    }
    let target = cover_file(&id);
    let _ = fs::create_dir_all(target.parent().unwrap_or(FsPath::new(".")));
    if fs::write(&target, &bytes).is_err() {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    }
    clear_cover_cache(&id);
    accounts::events::audit("new cover", &book.title);
    StatusCode::NO_CONTENT.into_response()
}
