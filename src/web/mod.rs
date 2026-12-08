// Store-style web pages: home shelves, search, book, series and author pages.
// One HTML shell; the script draws each page from /api/books.

use std::sync::{Arc, Mutex};

use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, put},
    Json, Router,
};
use serde::{Deserialize, Serialize};

use crate::{
    drop::authorised,
    kobo::{reviews, tags},
    library::{
        models::{book_id, LibraryState},
        progress,
    },
};

const PAGE: &str = include_str!("store.html");
const STYLE: &str = include_str!("store.css");
const SCRIPT: &str = include_str!("store.js");

pub fn create_web_router() -> Router<Arc<Mutex<LibraryState>>> {
    Router::new()
        .route("/store", get(page))
        .route("/store/{*rest}", get(page))
        .route("/store.css", get(style))
        .route("/store.js", get(script))
        .route("/api/books", get(books))
        .route("/api/books/{id}/review", put(review))
        .route("/api/collections", get(collections).post(new_collection))
        .route("/api/collections/{id}", put(edit_collection).delete(drop_collection))
}

async fn page(headers: HeaderMap) -> Response {
    if !authorised(&headers) {
        return Redirect::to("/").into_response();
    }

    let key: String = crate::accounts::token().chars().filter(|c| c.is_ascii_alphanumeric() || "-_.~".contains(*c)).collect();
    let admin = crate::accounts::current().is_some_and(|w| w.admin);
    Html(PAGE.replace("{{KEY}}", &key).replace("{{ADMIN}}", if admin { "1" } else { "" })).into_response()
}

async fn style() -> Response {
    ([(header::CONTENT_TYPE, "text/css; charset=utf-8")], STYLE).into_response()
}

async fn script() -> Response {
    (
        [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
        SCRIPT,
    )
        .into_response()
}

#[derive(Serialize)]
struct Series {
    id: String,
    name: String,
    number: f64,
}

#[derive(Serialize)]
struct Item {
    id: String,
    title: String,
    author: String,
    description: String,
    series: Option<Series>,
    format: &'static str,
    drm: bool,
    size: u64,
    added: u64,
    percent: f64,
    status: &'static str,
    rating: Option<u8>,
    review_title: String,
    review_body: String,
    private: bool,
    editable: bool,
    cover_v: u64,
    minutes: u32,
    remaining: u32,
    first: u64,
    last: u64,
}

async fn books(State(library): State<Arc<Mutex<LibraryState>>>, headers: HeaderMap) -> Response {
    if !authorised(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let (path, books) = {
        let library = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (library.path.clone(), crate::library::owners::filter(&library.books))
    };
    let states = progress::snapshot(&path);

    let items: Vec<Item> = books
        .iter()
        .map(|book| {
            let id = book.id.to_string();
            let state = states.get(&id);
            let percent = state.map(|s| s.percent).unwrap_or(0.0);
            let status = match state {
                Some(s) if s.status == "Finished" || (s.status != "ReadyToRead" && s.percent >= 99.5) => "finished",
                Some(s) if s.percent > 0.0 && s.status != "ReadyToRead" => "reading",
                _ => "unread",
            };
            let review = reviews::get(&id).unwrap_or_default();

            Item {
                title: book.title.clone(),
                author: book.author.clone(),
                description: book.description.clone(),
                series: book.series.as_ref().map(|s| Series {
                    id: book_id(&format!("series|{}", s.name)).to_string(),
                    name: s.name.clone(),
                    number: s.number,
                }),
                format: book.format(),
                drm: book.drm,
                size: book.size,
                added: book
                    .modified
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                percent,
                status,
                minutes: state.map(|s| s.minutes).unwrap_or(0),
                remaining: state.map(|s| s.remaining).unwrap_or(0),
                first: state.map(|s| s.first).unwrap_or(0),
                last: state.map(|s| s.updated).unwrap_or(0),
                rating: review.rating,
                review_title: review.title,
                review_body: review.body,
                private: crate::library::owners::get(&book.path).is_some_and(|o| o.private),
                editable: crate::library::owners::may_edit(&book.path),
                cover_v: std::fs::metadata(crate::library::edits::cover_file(&id))
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs())
                    .unwrap_or(0),
                id,
            }
        })
        .collect();

    Json(items).into_response()
}

#[derive(Deserialize)]
struct ReviewForm {
    rating: Option<u8>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    body: String,
}

async fn review(
    State(library): State<Arc<Mutex<LibraryState>>>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(form): Json<ReviewForm>,
) -> Response {
    if !authorised(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }

    let known = library
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .find_book_by_id(&id)
        .is_some();
    if !known {
        return StatusCode::NOT_FOUND.into_response();
    }

    reviews::set(&id, form.rating, form.title, form.body);
    StatusCode::NO_CONTENT.into_response()
}

// Collections. Json<> only accepts application/json, which a plain form on
// another site cannot send, so these cannot be triggered cross-site.

#[derive(Deserialize)]
struct CollectionForm {
    name: Option<String>,
    items: Option<Vec<String>>,
}

#[derive(Serialize)]
struct Collection {
    id: String,
    name: String,
    items: Vec<String>,
}

async fn collections(headers: HeaderMap) -> Response {
    if !authorised(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let list: Vec<Collection> = tags::list()
        .into_iter()
        .map(|t| Collection { id: t.id, name: t.name, items: t.items })
        .collect();
    Json(list).into_response()
}

async fn new_collection(headers: HeaderMap, Json(form): Json<CollectionForm>) -> Response {
    if !authorised(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    match tags::create(form.name.as_deref().unwrap_or_default(), form.items.unwrap_or_default()) {
        Some(t) => Json(Collection { id: t.id, name: t.name, items: t.items }).into_response(),
        None => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn edit_collection(
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(form): Json<CollectionForm>,
) -> Response {
    if !authorised(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let mut done = true;
    if let Some(name) = form.name {
        done &= tags::rename(&id, &name);
    }
    if let Some(items) = form.items {
        done &= tags::set_items(&id, items);
    }
    if done { StatusCode::NO_CONTENT } else { StatusCode::NOT_FOUND }.into_response()
}

async fn drop_collection(headers: HeaderMap, Path(id): Path<String>) -> Response {
    if !authorised(&headers) {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if tags::remove(&id) { StatusCode::NO_CONTENT } else { StatusCode::NOT_FOUND }.into_response()
}
