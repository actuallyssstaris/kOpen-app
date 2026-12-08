use std::{
    io::Write,
    sync::{Arc, Mutex},
};

use axum::{
    body::Bytes,
    extract::{OriginalUri, Path, State},
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{delete, get, post},
    Json, Router,
};

use flate2::{write::GzEncoder, Compression};
use tracing::{debug, info, warn};

use crate::{
    kobo::{models::SyncToken, store, tags},
    library::{
        models::{refresh, retire, Book, LibraryState},
        progress,
    },
};

use super::models::{Entitlement, ReadingState, SyncEvent};

static SYNC_CACHE: Mutex<Option<Cached>> = Mutex::new(None);

const SYNCTOKEN_HEADER: &str = "x-kobo-synctoken";

struct Cached {
    who: String,
    version: u64,
    state: u64,
    json: Bytes,
    gzip: Bytes,
}

pub fn create_library_router() -> Router<Arc<Mutex<LibraryState>>> {
    Router::new()
        .route("/{book_id}", delete(handle_delete))
        .route("/{book_id}/state", get(handle_state).put(handle_book_state))
        .route("/{book_id}/metadata", get(handle_metadata))
        .route("/tags", post(create_tag))
        .route("/tags/{tag_id}", axum::routing::put(tag).delete(tag))
        .route("/tags/{tag_id}/items", post(tag_items))
        .route("/tags/{tag_id}/items/delete", post(tag_items))
        .route("/sync", get(handle_sync))
        .fallback(store::forward)
}

async fn handle_state(
    State(library): State<Arc<Mutex<LibraryState>>>,
    Path(book_id): Path<String>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
) -> Response {
    let (found, library_path) = {
        let state = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        (
            state.find_book_by_id(&book_id).map(|book| book.id),
            state.path.clone(),
        )
    };

    let Some(id) = found else {
        return not_ours(method, uri, headers, Bytes::new(), StatusCode::NOT_FOUND).await;
    };

    let states = crate::accounts::blocking(move || progress::load(&library_path, &book_id))
        .await
        .ok()
        .flatten()
        .map(|progress| ReadingState::new(id, &progress))
        .into_iter()
        .collect();

    Json(super::models::ReadingStates { ReadingStates: states }).into_response()
}

async fn handle_book_state(
    State(library): State<Arc<Mutex<LibraryState>>>,
    Path(book_id): Path<String>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (found, library_path) = {
        let state = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        (
            state.find_book_by_id(&book_id).is_some(),
            state.path.clone(),
        )
    };

    if !found {
        return not_ours(method, uri, headers, body, StatusCode::NOT_FOUND).await;
    }

    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) else {
        return StatusCode::BAD_REQUEST.into_response();
    };

    let state = value
        .get("ReadingStates")
        .and_then(|states| states.as_array())
        .and_then(|states| states.first())
        .cloned()
        .unwrap_or(value);

    let text = |pointer: &str| {
        state
            .pointer(pointer)
            .and_then(|field| field.as_str())
            .unwrap_or_default()
    };
    let number = |pointer: &str| state.pointer(pointer).and_then(|field| field.as_f64());

    let percent = number("/CurrentBookmark/ProgressPercent").unwrap_or_default();
    let chapter = text("/CurrentBookmark/Location/Source").to_string();
    let chapter_percent = number("/CurrentBookmark/ContentSourceProgressPercent");
    let span = text("/CurrentBookmark/Location/Value").to_string();
    let status = text("/StatusInfo/Status").to_string();
    let minutes = number("/Statistics/SpentReadingMinutes").map(|m| m as u32);
    let remaining = number("/Statistics/RemainingTimeMinutes").map(|m| m as u32);

    let log_chapter = chapter.clone();
    let log_span = span.clone();
    let wanted_id = book_id.clone();
    let saved = crate::accounts::blocking(move || {
        progress::update(&library_path, &wanted_id, |stored| {
            let fallback = stored.clone().unwrap_or_default();
            let incoming = progress::Progress {
                percent,
                chapter: if chapter.is_empty() {
                    fallback.chapter
                } else {
                    chapter
                },
                chapter_percent: chapter_percent.unwrap_or(fallback.chapter_percent),
                status,
                span: if span.is_empty() {
                    fallback.span
                } else {
                    span
                },
                ..Default::default()
            };

            let before = stored.clone().unwrap_or_default();
            let mut merged = progress::merge(stored, incoming);
            merged.minutes = minutes.unwrap_or(0).max(before.minutes);
            merged.remaining = remaining.unwrap_or(before.remaining);
            merged.first = if before.first > 0 { before.first } else if merged.percent > 0.0 { progress::now() } else { 0 };
            merged
        })
    })
    .await;

    match saved {
        Ok(Ok(_)) => {}
        Ok(Err(error)) => {
            warn!("cannot store the reading state of {book_id}: {error}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        Err(error) => {
            warn!("cannot store the reading state of {book_id}: {error}");
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }

    let chapter = log_chapter;
    let span = log_span;

    info!(
        "reading state from the device: {book_id} {percent:.1}% {chapter}{}",
        if span.is_empty() {
            String::new()
        } else {
            format!(" #{span}")
        }
    );

    StatusCode::OK.into_response()
}

async fn handle_metadata(
    State(library): State<Arc<Mutex<LibraryState>>>,
    Path(book_id): Path<String>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
) -> Response {
    let metadata = {
        let library = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        library
            .find_book_by_id(&book_id)
            .map(|book| Entitlement::new(book).BookMetadata)
    };

    match metadata {
        Some(metadata) => Json(vec![metadata]).into_response(),
        None => not_ours(method, uri, headers, Bytes::new(), StatusCode::NOT_FOUND).await,
    }
}

async fn handle_delete(
    State(library): State<Arc<Mutex<LibraryState>>>,
    Path(book_id): Path<String>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
) -> Response {
    let (found, library_path) = {
        let state = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        (
            state.find_book_by_id(&book_id).map(|book| book.path.clone()),
            state.path.clone(),
        )
    };

    let Some(path) = found else {
        debug!("delete for unknown book {book_id}");
        return not_ours(method, uri, headers, Bytes::new(), StatusCode::NO_CONTENT).await;
    };

    match retire(&library_path, &path).await {
        Ok(None) => info!("deleted on device: {}", path.display()),
        Ok(Some(target)) => info!("deleted on device: {} -> {}", path.display(), target.display()),
        Err(error) => {
            warn!("cannot delete {}: {error}", path.display());
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    }

    let _ = crate::accounts::blocking(move || progress::remove(&library_path, &book_id)).await;

    refresh(library).await;
    StatusCode::NO_CONTENT.into_response()
}

// A store book, or something we don't handle: Kobo answers if the store is on.
async fn not_ours(
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
    otherwise: StatusCode,
) -> Response {
    if store::enabled() {
        store::forward(method, uri, headers, body).await
    } else {
        otherwise.into_response()
    }
}

// Collections live here. Ones that already existed in the Kobo cloud are
// unknown to us and still go to Kobo.
async fn create_tag(body: Bytes) -> Response {
    let body: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    let name = body.get("Name").and_then(|v| v.as_str()).unwrap_or_default();

    match tags::create(name, tags::items_from(&body)) {
        Some(tag) => {
            info!("collection created: {}", tag.name);
            (StatusCode::CREATED, Json(serde_json::json!(tag.id))).into_response()
        }
        None => StatusCode::BAD_REQUEST.into_response(),
    }
}

async fn tag(
    Path(tag_id): Path<String>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !tags::exists(&tag_id) {
        return not_ours(method, uri, headers, body, StatusCode::NOT_FOUND).await;
    }

    let done = if method == Method::DELETE {
        tags::remove(&tag_id)
    } else {
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
        tags::rename(&tag_id, body.get("Name").and_then(|v| v.as_str()).unwrap_or_default())
    };

    if done { StatusCode::OK } else { StatusCode::BAD_REQUEST }.into_response()
}

async fn tag_items(
    Path(tag_id): Path<String>,
    method: Method,
    uri: OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !tags::exists(&tag_id) {
        return not_ours(method, uri, headers, body, StatusCode::OK).await;
    }

    let parsed: serde_json::Value = serde_json::from_slice(&body).unwrap_or_default();
    let items = tags::items_from(&parsed);
    let done = if uri.path().ends_with("/delete") {
        tags::remove_items(&tag_id, &items)
    } else {
        tags::add_items(&tag_id, items)
    };

    if done { StatusCode::OK } else { StatusCode::NOT_FOUND }.into_response()
}

async fn handle_sync(
    State(library): State<Arc<Mutex<LibraryState>>>,
    headers: HeaderMap,
) -> Response {
    let (version, books, library_path) = {
        let library = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        (
            library.version ^ crate::library::owners::generation().rotate_left(32),
            crate::library::owners::filter(&library.books),
            library.path.clone(),
        )
    };

    let state = progress::generation();

    let known = headers
        .get(SYNCTOKEN_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(SyncToken::decode);

    // Collections ride along with the library sync whenever they changed.
    let tags_due = known.as_ref().is_none_or(|token| token.tags != tags::generation());

    if store::enabled() || tags_due {
        return sync_with_store(version, state, books, library_path, known, headers).await;
    }

    let compressed = accepts_gzip(&headers);
    let (body, encoded) = match known {
        Some(token) if token.current(version, state) => (Bytes::from_static(b"[]"), false),
        _ => {
            if let Some(hit) = cached_sync(version, state, compressed) {
                hit
            } else {
                crate::accounts::blocking(move || {
                    sync_body(version, state, &books, &library_path, compressed)
                })
                .await
                .unwrap_or_else(|_| (Bytes::from_static(b"[]"), false))
            }
        }
    };

    let mut response_headers = HeaderMap::new();
    if let Ok(token) = HeaderValue::try_from(SyncToken { tags: tags::generation(), ..SyncToken::new(version, state) }.encode()) {
        response_headers.insert(SYNCTOKEN_HEADER, token);
    }
    response_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );

    if encoded {
        response_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        response_headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    }

    (StatusCode::OK, response_headers, body).into_response()
}

// Our books plus whatever Kobo says changed in the store library.
async fn sync_with_store(
    version: u64,
    state: u64,
    books: Arc<Vec<Book>>,
    library_path: String,
    known: Option<SyncToken>,
    headers: HeaderMap,
) -> Response {
    let ours_current = known
        .as_ref()
        .is_some_and(|token| token.current(version, state));

    let mut events: Vec<serde_json::Value> = if ours_current {
        Vec::new()
    } else {
        let (body, _) = crate::accounts::blocking(move || {
            sync_body(version, state, &books, &library_path, false)
        })
        .await
        .unwrap_or_else(|_| (Bytes::from_static(b"[]"), false));

        serde_json::from_slice(&body).unwrap_or_default()
    };

    let mut ask = store::without_gzip(&headers);
    ask.remove(SYNCTOKEN_HEADER);
    if let Some(Ok(value)) = known
        .as_ref()
        .and_then(|token| token.kobo.as_deref())
        .map(HeaderValue::from_str)
    {
        ask.insert(SYNCTOKEN_HEADER, value);
    }

    let mut token = SyncToken::new(version, state);
    let tag_generation = tags::generation();
    if known.as_ref().is_none_or(|known| known.tags != tag_generation) {
        events.extend(tags::sync_events());
    }
    token.tags = tag_generation;
    token.kobo = known.and_then(|token| token.kobo);

    let mut response_headers = HeaderMap::new();

    let reply = if store::enabled() {
        store::send(Method::GET, "/library/sync", &ask, Bytes::new()).await
    } else {
        None
    };

    if let Some(reply) = reply {
        // Expired login and the like: let the device deal with it as usual.
        if !reply.status().is_success() {
            return store::into_response(reply).await;
        }

        let reply_headers = reply.headers().clone();
        if let Some(kobo) = reply_headers
            .get(SYNCTOKEN_HEADER)
            .and_then(|value| value.to_str().ok())
        {
            token.kobo = Some(kobo.to_string());
        }
        if let Some(more) = reply_headers.get("x-kobo-sync") {
            response_headers.insert("x-kobo-sync", more.clone());
        }

        match reply.json::<Vec<serde_json::Value>>().await {
            Ok(store_events) => events.extend(store_events),
            Err(error) => warn!("kobo store sync unreadable: {error}"),
        }
    }

    if let Ok(value) = HeaderValue::try_from(token.encode()) {
        response_headers.insert(SYNCTOKEN_HEADER, value);
    }
    response_headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );

    let json = serde_json::to_vec(&events).unwrap_or_default();
    if accepts_gzip(&headers) {
        response_headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        response_headers.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
        return (StatusCode::OK, response_headers, gzip(&json)).into_response();
    }

    (StatusCode::OK, response_headers, json).into_response()
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get(header::ACCEPT_ENCODING)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.to_ascii_lowercase().contains("gzip"))
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
    let _ = encoder.write_all(data);

    encoder.finish().unwrap_or_default()
}

fn cached_sync(version: u64, state: u64, compressed: bool) -> Option<(Bytes, bool)> {
    let cache = SYNC_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    let cached = cache
        .as_ref()
        .filter(|cached| cached.who == crate::accounts::space_key() && cached.version == version && cached.state == state)?;

    Some(if compressed {
        (cached.gzip.clone(), true)
    } else {
        (cached.json.clone(), false)
    })
}

fn sync_body(
    version: u64,
    state: u64,
    books: &[Book],
    library_path: &str,
    compressed: bool,
) -> (Bytes, bool) {
    if let Some(hit) = cached_sync(version, state, compressed) {
        return hit;
    }

    let states = progress::snapshot(library_path);

    let events: Vec<SyncEvent> = books
        .iter()
        .map(|book| {
            let state = states
                .get(&book.id.to_string())
                .map(|progress| ReadingState::new(book.id, progress));

            SyncEvent::new(book, state)
        })
        .collect();
    let json = Bytes::from(serde_json::to_vec(&events).unwrap_or_default());
    let zipped = Bytes::from(gzip(&json));

    *SYNC_CACHE
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Cached {
        who: crate::accounts::space_key(),
        version,
        state,
        json: json.clone(),
        gzip: zipped.clone(),
    });

    if compressed {
        (zipped, true)
    } else {
        (json, false)
    }
}
