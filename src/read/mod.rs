use std::{
    collections::{BTreeMap, HashMap},
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use axum::{
    body::{Body, Bytes},
    extract::{Path as Route, Query, State},
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, put},
    Json, Router,
};
use epub::doc::{EpubDoc, NavPoint};
use flate2::{write::GzEncoder, Compression};
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::{
    drop::{authorised, Status},
    library::{
        epub::{decode, first_image, resolve},
        models::{Book, LibraryState},
        progress::{self, Progress},
    },
};

const SHELF: &str = include_str!("shelf.html");
const OFFLINE: &str = include_str!("offline.html");
const MANIFEST: &str = include_str!("manifest.webmanifest");
const WORKER: &str = include_str!("sw.js");
const PWA: &str = include_str!("pwa.js");
const SHELF_JS: &str = include_str!("shelf.js");
const ICON_192: &[u8] = include_bytes!("icon-192.png");
const ICON_512: &[u8] = include_bytes!("icon-512.png");
const ICON_MASKABLE: &[u8] = include_bytes!("icon-maskable-512.png");
const READER: &str = include_str!("reader.html");
const STYLE: &str = include_str!("reader.css");
const SCRIPT: &str = include_str!("reader.js");

const THUMB: (u32, u32) = (149, 223);
const COVER: (u32, u32) = (355, 530);
const MAX_CACHED_BOOKS: usize = 3;
const MAX_CACHED_BYTES: u64 = 96 * 1024 * 1024;
const MAX_CACHED_PARSES: usize = 3;

type CachedArchive = Arc<Mutex<zip::ZipArchive<Cursor<Arc<[u8]>>>>>;

struct CachedBook {
    path: PathBuf,
    size: u64,
    bytes: Arc<[u8]>,
    archive: Option<CachedArchive>,
}

struct CachedStructure {
    path: PathBuf,
    size: u64,
    body: Arc<Structure>,
}

struct CachedIndex {
    path: PathBuf,
    size: u64,
    resources: Arc<HashMap<String, (String, String)>>,
}

struct ShelfPage {
    who: String,
    library: u64,
    progress: u64,
    html: Bytes,
    gzip: Bytes,
}

static BOOKS: Mutex<Vec<CachedBook>> = Mutex::new(Vec::new());
static SHELF_PAGES: Mutex<Option<ShelfPage>> = Mutex::new(None);
static STRUCTURES: Mutex<Vec<CachedStructure>> = Mutex::new(Vec::new());
static INDEXES: Mutex<Vec<CachedIndex>> = Mutex::new(Vec::new());

pub fn create_read_router() -> Router<Arc<Mutex<LibraryState>>> {
    Router::new()
        .route("/", get(home))
        .route("/shelf", get(shelf))
        .route("/read", get(move || async { Redirect::to("/") }))
        .route("/offline", get(offline))
        .route("/manifest.webmanifest", get(manifest_json))
        .route("/sw.js", get(worker))
        .route("/pwa.js", get(pwa))
        .route("/shelf.js", get(shelf_script))
        .route("/icon-192.png", get(icon_192))
        .route("/icon-512.png", get(icon_512))
        .route("/icon-maskable-512.png", get(icon_maskable))
        .route("/reader.css", get(style))
        .route("/reader.js", get(script))
        .route("/read/{book_id}", get(reader))
        .route("/read/{book_id}/manifest", get(manifest))
        .route("/read/{book_id}/progress", put(write_progress))
        .route("/read/{book_id}/res/{*path}", get(resource))
}

#[derive(Debug, Serialize)]
struct Manifest {
    title: String,
    author: String,
    layout: &'static str,
    version: String,
    chapters: Vec<Chapter>,
    pages: Vec<Page>,
    progress: View,
}

#[derive(Debug, Serialize, Clone)]
struct Chapter {
    href: String,
    label: String,
}

#[derive(Debug, Serialize, Clone)]
struct Page {
    href: String,
    src: String,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
struct View {
    percent: f64,
    chapter: String,
    chapter_percent: f64,
    page: u32,
    status: String,
}

impl From<Option<Progress>> for View {
    fn from(progress: Option<Progress>) -> Self {
        progress
            .map(|progress| Self {
                percent: progress.percent,
                chapter: progress.chapter,
                chapter_percent: progress.chapter_percent,
                page: progress.page,
                status: progress.status,
            })
            .unwrap_or_default()
    }
}

fn version_of(book: &Book) -> String {
    let stamp = book
        .modified
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);

    format!("{:x}-{:x}", book.size, stamp)
}

async fn home(headers: HeaderMap, Query(status): Query<Status>) -> Response {
    if authorised(&headers) {
        return Redirect::to("/store").into_response();
    }

    crate::accounts::web::login_page(status.status.as_deref(), status.step.as_deref()).into_response()
}

async fn shelf(
    State(library): State<Arc<Mutex<LibraryState>>>,
    headers: HeaderMap,
    Query(status): Query<Status>,
) -> Response {
    if !authorised(&headers) {
        return crate::accounts::web::login_page(status.status.as_deref(), status.step.as_deref()).into_response();
    }

    let (library_path, books, library_version) = {
        let state = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        (
            state.path.clone(),
            crate::library::owners::filter(&state.books),
            state.version ^ crate::library::owners::generation().rotate_left(32),
        )
    };

    let generation = progress::generation();

    if let Some(page) = cached_shelf(library_version, generation) {
        return page.into_response(headers);
    }

    let page = match crate::accounts::blocking(move || {
        build_shelf(&library_path, &books, library_version, generation)
    })
    .await
    {
        Ok(page) => page,
        Err(_) => return StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    };

    *SHELF_PAGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(ShelfPage {
        who: crate::accounts::space_key(),
        library: page.library,
        progress: page.progress,
        html: page.html.clone(),
        gzip: page.gzip.clone(),
    });

    page.into_response(headers)
}

const READ_ICON: &str = r#"<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3.2 8.5 6.4 11.7 12.8 4.6"/></svg>"#;
const UNREAD_ICON: &str = r#"<svg viewBox="0 0 16 16" width="14" height="14" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="M3.5 6.5a4.8 4.8 0 1 1 1 5.2"/><path d="M3.5 3.3v3.2h3.2"/></svg>"#;

fn is_finished(state: Option<&Progress>) -> bool {
    state.is_some_and(|progress| {
        progress.status != "ReadyToRead"
            && (progress.status == "Finished" || progress.percent >= 99.5)
    })
}

fn is_active(state: Option<&Progress>) -> bool {
    state.is_some_and(|progress| {
        progress.percent > 0.0
            && progress.status != "Finished"
            && progress.status != "ReadyToRead"
    })
}

enum ShelfItem<'a> {
    Book(&'a Book, Option<&'a Progress>),
    Stack {
        series: String,
        author: String,
        books: Vec<(&'a Book, Option<&'a Progress>)>,
    },
}

fn group_shelf<'a>(
    books: &'a [Book],
    states: &'a HashMap<String, Progress>,
) -> Vec<ShelfItem<'a>> {
    let mut active_books: Vec<(&Book, Option<&Progress>)> = Vec::new();
    let mut manga_groups: BTreeMap<String, Vec<(&Book, Option<&Progress>)>> = BTreeMap::new();
    let mut rest: Vec<ShelfItem<'a>> = Vec::new();

    for book in books {
        let state = states.get(&book.id.to_string());
        if !is_finished(state) && is_active(state) {
            active_books.push((book, state));
            continue;
        }
        if book.fixed_layout {
            if let Some(series) = &book.series {
                let key = series.name.trim().to_lowercase();
                if !key.is_empty() {
                    manga_groups.entry(key).or_default().push((book, state));
                    continue;
                }
            }
        }
        rest.push(ShelfItem::Book(book, state));
    }

    active_books.sort_by(|(left, left_state), (right, right_state)| {
        let left_stamp = left_state.map(|state| state.updated).unwrap_or_default();
        let right_stamp = right_state.map(|state| state.updated).unwrap_or_default();
        right_stamp
            .cmp(&left_stamp)
            .then_with(|| left.title.cmp(&right.title))
    });

    for (_, mut group) in manga_groups {
        group.sort_by(|(left, _), (right, _)| {
            let ln = left.series.as_ref().map(|s| s.number).unwrap_or(0.0);
            let rn = right.series.as_ref().map(|s| s.number).unwrap_or(0.0);
            ln.total_cmp(&rn).then_with(|| left.title.cmp(&right.title))
        });
        if group.len() >= 2 {
            let series = group[0]
                .0
                .series
                .as_ref()
                .map(|s| s.name.trim().to_string())
                .unwrap_or_default();
            let author = group
                .iter()
                .find_map(|(book, _)| {
                    let trimmed = book.author.trim();
                    (!trimmed.is_empty()).then(|| book.author.clone())
                })
                .unwrap_or_default();
            rest.push(ShelfItem::Stack {
                series,
                author,
                books: group,
            });
        } else if let Some((book, state)) = group.pop() {
            rest.push(ShelfItem::Book(book, state));
        }
    }

    rest.sort_by(|left, right| {
        let left_name = match left {
            ShelfItem::Book(book, _) => book.title.as_str(),
            ShelfItem::Stack { series, .. } => series.as_str(),
        };
        let right_name = match right {
            ShelfItem::Book(book, _) => book.title.as_str(),
            ShelfItem::Stack { series, .. } => series.as_str(),
        };
        left_name
            .to_lowercase()
            .cmp(&right_name.to_lowercase())
            .then_with(|| left_name.cmp(right_name))
    });

    let mut items = Vec::with_capacity(active_books.len() + rest.len());
    for (book, state) in active_books {
        items.push(ShelfItem::Book(book, state));
    }
    items.extend(rest);
    items
}

fn author_markup(author: &str) -> String {
    if author.trim().is_empty() {
        String::from(r#"<span class="by" aria-hidden="true"></span>"#)
    } else {
        let escaped = escape(author);
        format!(
            r#"<button class="by" type="button" data-author="{escaped}" aria-label="Search books by {escaped}">{escaped}</button>"#
        )
    }
}

fn render_book_item(book: &Book, state: Option<&Progress>, key: &str) -> String {
    let percent = state.map(|state| state.percent).unwrap_or_default();
    let finished = is_finished(state);
    let in_progress = !finished && is_active(state);
    let cover = format!("/{key}/covers/{}/{}/{}/false/image.jpg", book.id, THUMB.0, THUMB.1);
    let crisp = format!("/{key}/covers/{}/{}/{}/false/image.jpg", book.id, COVER.0, COVER.1);

    let meter = if finished {
        r#"<progress max="100" value="100.0"></progress><span>Finished</span>"#.to_string()
    } else if in_progress {
        format!(
            r#"<progress max="100" value="{percent:.1}"></progress><span>{percent:.0}%</span>"#
        )
    } else {
        String::new()
    };

    let actions = if in_progress {
        format!(
            r#"<div class="cover-actions"><button class="cover-action" type="button" data-action="read" aria-label="Mark as read" title="Mark as read">{READ_ICON}</button><button class="cover-action" type="button" data-action="unread" aria-label="Mark as unread" title="Mark as unread">{UNREAD_ICON}</button></div>"#
        )
    } else if finished {
        format!(
            r#"<div class="cover-actions"><button class="cover-action" type="button" data-action="unread" aria-label="Mark as unread" title="Mark as unread">{UNREAD_ICON}</button></div>"#
        )
    } else {
        String::new()
    };

    let series = book
        .series
        .as_ref()
        .map(|series| format!(r#" data-series="{}""#, escape(&series.name)))
        .unwrap_or_default();

    format!(
        r#"<li class="book" data-book="{id}"{series}><div class="cover-box"><div class="cover" data-initials="{initials}"><img src="{cover}" srcset="{cover} 1x, {crisp} 2x" alt="" loading="lazy" decoding="async"></div>{actions}</div><a class="book-link" href="/read/{id}"><span class="name">{title}</span></a>{author}<span class="read-line">{meter}</span></li>"#,
        id = book.id,
        series = series,
        initials = escape(&initials(&book.title)),
        cover = cover,
        crisp = crisp,
        actions = actions,
        title = escape(&book.title),
        author = author_markup(&book.author),
        meter = meter,
    )
}

fn build_shelf(library_path: &str, books: &[Book], library_version: u64, generation: u64) -> ShelfPage {
    let states = progress::snapshot(library_path);
    let reading = states
        .values()
        .filter(|progress| !is_finished(Some(progress)) && is_active(Some(progress)))
        .count();

    let items = group_shelf(books, &states);
    let mut markup = String::new();
    let key = crate::accounts::token();

    for item in &items {
        match item {
            ShelfItem::Book(book, state) => {
                markup.push_str(&render_book_item(book, *state, &key));
                markup.push('\n');
            }
            ShelfItem::Stack {
                series,
                author,
                books,
            } => {
                let total = books.len();
                let done = books
                    .iter()
                    .filter(|(_, state)| is_finished(*state))
                    .count();
                let (top_book, _) = books
                    .iter()
                    .find(|(_, state)| !is_finished(*state))
                    .unwrap_or(&books[0]);
                let cover = format!(
                    "/{key}/covers/{}/{}/{}/false/image.jpg",
                    top_book.id, THUMB.0, THUMB.1
                );
                let crisp = format!(
                    "/{key}/covers/{}/{}/{}/false/image.jpg",
                    top_book.id, COVER.0, COVER.1
                );
                let meter = if done == total {
                    r#"<progress max="100" value="100.0"></progress><span>Finished</span>"#
                        .to_string()
                } else if done > 0 {
                    let pct = (done as f64 / total as f64) * 100.0;
                    format!(
                        r#"<progress max="100" value="{pct:.1}"></progress><span>{done}/{total} read</span>"#
                    )
                } else {
                    String::new()
                };

                let mut nested = String::new();
                for (book, state) in books {
                    nested.push_str(&render_book_item(book, *state, &key));
                }

                let series_esc = escape(series);
                markup.push_str(&format!(
                    r#"<li class="book stack" data-stack="{series_esc}" data-count="{total}" data-done="{done}"><div class="cover-box"><div class="cover" data-initials="{initials}"><img src="{cover}" srcset="{cover} 1x, {crisp} 2x" alt="" loading="lazy" decoding="async"></div><span class="stack-count" aria-hidden="true">{total} vols</span></div><button class="book-link stack-trigger" type="button" aria-haspopup="dialog" aria-label="Open {series_esc}, {total} volumes"><span class="name">{series_esc}</span></button>{author}<span class="read-line">{meter}</span><template class="stack-books">{nested}</template></li>"#,
                    series_esc = series_esc,
                    total = total,
                    done = done,
                    initials = escape(&initials(series)),
                    cover = cover,
                    crisp = crisp,
                    author = author_markup(author),
                    meter = meter,
                    nested = nested,
                ));
                markup.push('\n');
            }
        }
    }

    let lede = if reading > 0 {
        format!("{} books · {reading} in progress", books.len())
    } else {
        format!("{} books", books.len())
    };

    let html = Bytes::from(
        SHELF
            .replace("{{COUNT}}", &lede)
            .replace("{{BOOKS}}", &markup)
            .into_bytes(),
    );
    let gzip = Bytes::from(deflate(&html));
    ShelfPage {
        who: crate::accounts::space_key(),
        library: library_version,
        progress: generation,
        html,
        gzip,
    }
}

fn cached_shelf(library: u64, progress: u64) -> Option<ShelfPage> {
    let cache = SHELF_PAGES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let page = cache.as_ref()?;

    if page.who != crate::accounts::space_key() || page.library != library || page.progress != progress {
        return None;
    }

    Some(ShelfPage {
        who: page.who.clone(),
        library: page.library,
        progress: page.progress,
        html: page.html.clone(),
        gzip: page.gzip.clone(),
    })
}

fn deflate(body: &[u8]) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    let _ = encoder.write_all(body);

    encoder.finish().unwrap_or_default()
}

impl ShelfPage {
    fn into_response(self, headers: HeaderMap) -> Response {
        let accepted = headers
            .get(header::ACCEPT_ENCODING)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.to_ascii_lowercase().contains("gzip"));

        let body = if accepted {
            Body::from(self.gzip)
        } else {
            Body::from(self.html)
        };
        let mut response = Response::new(body);
        let head = response.headers_mut();

        head.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        head.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        head.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));

        if accepted {
            head.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        }

        response
    }
}

async fn reader(
    State(library): State<Arc<Mutex<LibraryState>>>,
    headers: HeaderMap,
    Route(book_id): Route<String>,
) -> Response {
    if !authorised(&headers) {
        return Redirect::to("/").into_response();
    }

    let book = {
        let state = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        state.find_book_by_id(&book_id).cloned()
    };

    let Some(book) = book else {
        return StatusCode::NOT_FOUND.into_response();
    };

    if book.drm {
        return Redirect::to(&format!("/store/book/{}", book.id)).into_response();
    }

    Html(
        READER
            .replace("{{TITLE}}", &escape(&book.title))
            .replace("{{ID}}", &book.id.to_string()),
    )
    .into_response()
}

async fn manifest(
    State(library): State<Arc<Mutex<LibraryState>>>,
    headers: HeaderMap,
    Route(book_id): Route<String>,
) -> Response {
    if !authorised(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }

    let (book, library_path) = {
        let state = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        (state.find_book_by_id(&book_id).cloned(), state.path.clone())
    };

    let Some(book) = book else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let path = book.path.clone();
    let fixed = book.fixed_layout;
    let version = version_of(&book);
    let structure = match crate::accounts::blocking(move || structure_for(&path, fixed)).await {
        Ok(Some(structure)) => structure,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            warn!("cannot read {}: {error}", book.path.display());
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
    };

    let store = library_path.clone();
    let id = book_id.clone();
    let view = crate::accounts::blocking(move || View::from(progress::load(&store, &id)))
        .await
        .unwrap_or_default();

    let mut response = Json(Manifest {
        title: book.title.clone(),
        author: book.author.clone(),
        layout: if fixed { "fixed" } else { "flow" },
        version,
        chapters: structure.chapters.clone(),
        pages: structure.pages.clone(),
        progress: view,
    })
    .into_response();
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));

    response
}

async fn write_progress(
    State(library): State<Arc<Mutex<LibraryState>>>,
    headers: HeaderMap,
    Route(book_id): Route<String>,
    Json(view): Json<View>,
) -> Response {
    if !authorised(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }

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
        return StatusCode::NOT_FOUND.into_response();
    }

    let wanted_id = book_id.clone();
    let stored = crate::accounts::blocking(move || {
        let incoming = Progress {
            percent: view.percent.clamp(0.0, 100.0),
            chapter: view.chapter,
            chapter_percent: view.chapter_percent.clamp(0.0, 100.0),
            page: view.page,
            status: if view.status.is_empty() {
                "Reading".to_string()
            } else {
                view.status
            },
            ..Default::default()
        };

        progress::update(&library_path, &wanted_id, |stored| {
            progress::merge(stored, incoming)
        })
        .map(|_| ())
    })
    .await;

    match stored {
        Ok(Ok(())) => StatusCode::NO_CONTENT.into_response(),
        Ok(Err(error)) => {
            warn!("cannot store the progress of {book_id}: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
        Err(error) => {
            warn!("cannot store the progress of {book_id}: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn resource(
    State(library): State<Arc<Mutex<LibraryState>>>,
    headers: HeaderMap,
    uri: Uri,
    Route((book_id, path)): Route<(String, String)>,
) -> Response {
    if !authorised(&headers) {
        return StatusCode::NOT_FOUND.into_response();
    }

    let book = {
        let state = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        state.find_book_by_id(&book_id).cloned()
    };

    let Some(book) = book else {
        return StatusCode::NOT_FOUND.into_response();
    };

    let wanted = decode(path.trim_start_matches('/'));

    if wanted.is_empty() || wanted.contains("..") || wanted.starts_with('/') {
        return StatusCode::NOT_FOUND.into_response();
    }

    let served = book.path.clone();
    let opened = crate::accounts::blocking(move || open_resource(&served, &wanted)).await;

    match opened {
        Ok(Some((bytes, mime))) => {
            let mut response = Response::new(Body::from(bytes));
            let mime = HeaderValue::try_from(mime).unwrap_or(HeaderValue::from_static(OCTET));
            response.headers_mut().insert(header::CONTENT_TYPE, mime);
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static(if versioned(&uri) {
                    "private, max-age=31536000, immutable"
                } else {
                    "private, max-age=600"
                }),
            );

            response
        }
        Ok(None) => StatusCode::NOT_FOUND.into_response(),
        Err(error) => {
            warn!("cannot serve a file of {}: {error}", book.path.display());
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

const OCTET: &str = "application/octet-stream";

async fn offline() -> Response {
    asset(OFFLINE.as_bytes(), "text/html; charset=utf-8", false)
}

async fn manifest_json() -> Response {
    asset(MANIFEST.as_bytes(), "application/manifest+json", false)
}

async fn worker() -> Response {
    asset(WORKER.as_bytes(), "text/javascript; charset=utf-8", false)
}

async fn pwa() -> Response {
    asset(PWA.as_bytes(), "text/javascript; charset=utf-8", false)
}

async fn shelf_script(uri: Uri) -> Response {
    asset(
        SHELF_JS.as_bytes(),
        "text/javascript; charset=utf-8",
        versioned(&uri),
    )
}

async fn icon_192() -> Response {
    icon(ICON_192)
}

async fn icon_512() -> Response {
    icon(ICON_512)
}

async fn icon_maskable() -> Response {
    icon(ICON_MASKABLE)
}

fn icon(bytes: &'static [u8]) -> Response {
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, max-age=86400"),
    );

    response
}

async fn style(uri: Uri) -> Response {
    asset(STYLE.as_bytes(), "text/css; charset=utf-8", versioned(&uri))
}

async fn script(uri: Uri) -> Response {
    asset(
        SCRIPT.as_bytes(),
        "text/javascript; charset=utf-8",
        versioned(&uri),
    )
}

fn versioned(uri: &Uri) -> bool {
    uri.query()
        .is_some_and(|query| query.split('&').any(|pair| pair.starts_with("v=")))
}

fn asset(bytes: &'static [u8], mime: &'static str, immutable: bool) -> Response {
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    headers.insert(
        header::CACHE_CONTROL,
        if immutable {
            HeaderValue::from_static("public, max-age=31536000, immutable")
        } else {
            HeaderValue::from_static("no-cache")
        },
    );

    response
}

struct Structure {
    chapters: Vec<Chapter>,
    pages: Vec<Page>,
}

fn structure_for(path: &Path, fixed: bool) -> Option<Arc<Structure>> {
    let size = std::fs::metadata(path).ok()?.len();

    {
        let mut cache = STRUCTURES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(at) = cache
            .iter()
            .position(|cached| cached.path == path && cached.size == size)
        {
            let entry = cache.remove(at);
            let body = entry.body.clone();
            cache.push(entry);

            return Some(body);
        }
    }

    let body = Arc::new(structure_of(path, size, fixed)?);
    let mut cache = STRUCTURES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    if let Some(at) = cache
        .iter()
        .position(|cached| cached.path == path && cached.size == size)
    {
        let entry = cache.remove(at);
        let existing = entry.body.clone();
        cache.push(entry);
        return Some(existing);
    }

    while cache.len() >= MAX_CACHED_PARSES {
        cache.remove(0);
    }

    cache.push(CachedStructure {
        path: path.to_path_buf(),
        size,
        body: body.clone(),
    });

    Some(body)
}

fn structure_of(path: &Path, size: u64, fixed: bool) -> Option<Structure> {
    let mut doc = EpubDoc::new(path).ok()?;
    store_index(path, size, build_index(&doc.resources));
    let mut labels: HashMap<String, String> = HashMap::new();
    index_toc(&doc.toc, &mut labels);

    if labels.is_empty() {
        if let Some((nav, html)) = nav_document(&mut doc) {
            for (href, label) in nav_points(&html) {
                labels.entry(resolve(&nav, &href)).or_insert(label);
            }
        }
    }

    let mut chapters = Vec::new();

    for item in &doc.spine {
        if !item.linear {
            continue;
        }

        let Some(resource) = doc.resources.get(&item.idref) else {
            continue;
        };
        let href = resource.path.to_string_lossy().replace('\\', "/");
        let label = labels.get(&href).cloned().unwrap_or_default();

        chapters.push(Chapter { href, label });
    }

    let mut pages = Vec::new();

    if fixed {
        for chapter in &chapters {
            let Some(page) = doc.get_resource_str_by_path(&chapter.href) else {
                continue;
            };
            let Some(src) = first_image(&page) else {
                continue;
            };

            pages.push(Page {
                href: chapter.href.clone(),
                src: resolve(&chapter.href, &src),
            });
        }
    }

    Some(Structure { chapters, pages })
}

fn index_toc(points: &[NavPoint], labels: &mut HashMap<String, String>) {
    for point in points {
        let href = point.content.to_string_lossy().replace('\\', "/");
        let href = decode(href.split('#').next().unwrap_or_default());
        let label = point.label.trim();

        if !label.is_empty() {
            labels.entry(href).or_insert_with(|| label.to_string());
        }

        index_toc(&point.children, labels);
    }
}

fn nav_document<R: std::io::Read + std::io::Seek>(doc: &mut EpubDoc<R>) -> Option<(String, String)> {
    let path = doc
        .resources
        .values()
        .find(|resource| {
            resource
                .properties
                .as_deref()
                .is_some_and(|properties| properties.split_whitespace().any(|token| token == "nav"))
        })
        .or_else(|| {
            doc.resources.values().find(|resource| {
                let name = resource.path.to_string_lossy();

                name.ends_with("nav.xhtml") || name.ends_with("toc.xhtml")
            })
        })
        .map(|resource| resource.path.to_string_lossy().replace('\\', "/"))?;

    let html = doc.get_resource_str_by_path(&path)?;

    Some((path, html))
}

fn nav_points(html: &str) -> Vec<(String, String)> {
    let mut points = Vec::new();
    let mut rest = html;

    while let Some(at) = rest.find("<a") {
        rest = &rest[at..];

        let Some(after_tag) = rest.as_bytes().get(2) else {
            break;
        };
        if !after_tag.is_ascii_whitespace() {
            rest = &rest[2..];
            continue;
        }

        let Some(open_end) = rest.find('>') else {
            break;
        };
        let open_tag = &rest[..open_end];
        let Some(close) = rest[open_end + 1..].find("</a>") else {
            break;
        };

        if let Some(href_at) = open_tag.find("href=") {
            let after_eq = &open_tag[href_at + 5..];
            let quote = after_eq.as_bytes().first().copied();
            if matches!(quote, Some(b'"') | Some(b'\'')) {
                let quote = quote.unwrap() as char;
                let value = &after_eq[1..];
                if let Some(end) = value.find(quote) {
                    let href = decode(&value[..end]);
                    let label = strip_tags(&rest[open_end + 1..open_end + 1 + close]);
                    if !href.is_empty() {
                        points.push((href, label));
                    }
                }
            }
        }

        rest = &rest[open_end + 1 + close + 4..];
    }

    points
}

fn strip_tags(html: &str) -> String {
    let mut text = String::new();
    let mut inside = false;

    for character in html.chars() {
        match character {
            '<' => inside = true,
            '>' => inside = false,
            other if !inside => text.push(other),
            _ => {}
        }
    }

    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn initials(title: &str) -> String {
    title
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .take(2)
        .filter_map(|word| word.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            other => out.push(other),
        }
    }
    out
}

fn cached_book(path: &Path, size: u64) -> Option<(Arc<[u8]>, Option<CachedArchive>)> {
    {
        let mut cache = BOOKS
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(at) = cache
            .iter()
            .position(|cached| cached.path == path && cached.size == size)
        {
            let entry = cache.remove(at);
            let hit = (entry.bytes.clone(), entry.archive.clone());
            cache.push(entry);

            return Some(hit);
        }
    }

    if size > MAX_CACHED_BYTES {
        let bytes: Arc<[u8]> = Arc::from(std::fs::read(path).ok()?);
        return Some((bytes, None));
    }

    let bytes: Arc<[u8]> = Arc::from(std::fs::read(path).ok()?);
    let archive = zip::ZipArchive::new(Cursor::new(bytes.clone()))
        .ok()
        .map(|archive| Arc::new(Mutex::new(archive)));

    let mut cache = BOOKS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    if let Some(at) = cache
        .iter()
        .position(|cached| cached.path == path && cached.size == size)
    {
        let entry = cache.remove(at);
        let hit = (entry.bytes.clone(), entry.archive.clone());
        cache.push(entry);
        return Some(hit);
    }

    while cache.len() >= MAX_CACHED_BOOKS {
        cache.remove(0);
    }

    cache.push(CachedBook {
        path: path.to_path_buf(),
        size,
        bytes: bytes.clone(),
        archive: archive.clone(),
    });

    Some((bytes, archive))
}

fn open_resource(path: &Path, wanted: &str) -> Option<(Vec<u8>, String)> {
    let size = std::fs::metadata(path).ok()?.len();
    let resources = resources_for(path, size)?;
    let (name, mime) = resources.get(wanted)?;

    if let Some(content) = read_entry(path, size, name) {
        return Some((content, mime.clone()));
    }

    let (bytes, _) = cached_book(path, size)?;

    read_with_epub(&bytes, wanted)
}

fn resources_for(path: &Path, size: u64) -> Option<Arc<HashMap<String, (String, String)>>> {

    {
        let mut cache = INDEXES
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if let Some(at) = cache
            .iter()
            .position(|cached| cached.path == path && cached.size == size)
        {
            let entry = cache.remove(at);
            let resources = entry.resources.clone();
            cache.push(entry);

            return Some(resources);
        }
    }

    let doc = EpubDoc::new(path).ok()?;
    let resources = build_index(&doc.resources);
    store_index(path, size, resources.clone());

    Some(resources)
}

fn build_index(
    items: &HashMap<String, epub::doc::ResourceItem>,
) -> Arc<HashMap<String, (String, String)>> {
    let mut resources: HashMap<String, (String, String)> = HashMap::new();

    for resource in items.values() {
        let name = resource.path.to_string_lossy().replace('\\', "/");
        let entry = (
            resource.path.to_string_lossy().into_owned(),
            resource.mime.clone(),
        );
        let decoded = decode(&name);

        if decoded != name {
            resources.insert(decoded, entry.clone());
        }

        resources.insert(name, entry);
    }

    Arc::new(resources)
}

fn store_index(path: &Path, size: u64, resources: Arc<HashMap<String, (String, String)>>) {
    let mut cache = INDEXES
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    if let Some(at) = cache
        .iter()
        .position(|cached| cached.path == path && cached.size == size)
    {
        cache.remove(at);
    }

    while cache.len() >= MAX_CACHED_PARSES {
        cache.remove(0);
    }

    cache.push(CachedIndex {
        path: path.to_path_buf(),
        size,
        resources,
    });
}

fn read_entry(path: &Path, size: u64, name: &str) -> Option<Vec<u8>> {
    if size > MAX_CACHED_BYTES {
        let mut archive = zip::ZipArchive::new(std::fs::File::open(path).ok()?).ok()?;

        return content_of(&mut archive, name);
    }

    let (_, archive) = cached_book(path, size)?;
    let archive = archive?;
    let mut guard = archive
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());

    content_of(&mut guard, name)
}

fn content_of<R: std::io::Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    name: &str,
) -> Option<Vec<u8>> {
    let mut file = archive.by_name(name).ok()?;
    let mut content = Vec::with_capacity(file.size() as usize);

    std::io::Read::read_to_end(&mut file, &mut content).ok()?;

    Some(content)
}

fn read_with_epub(bytes: &[u8], wanted: &str) -> Option<(Vec<u8>, String)> {
    let mut doc = EpubDoc::from_reader(Cursor::new(bytes)).ok()?;

    let resource = doc.resources.values().find(|resource| {
        let path = resource.path.to_string_lossy().replace('\\', "/");

        path == wanted || decode(&path) == wanted
    })?;
    let mime = resource.mime.clone();
    let path = resource.path.clone();
    let content = doc
        .get_resource_by_path(&path)
        .or_else(|| doc.get_resource_by_path(decode(&path.to_string_lossy())))?;

    Some((content, mime))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::models::BookSeries;
    use uuid::Uuid;

    fn sample(title: &str, fixed: bool, series: Option<(&str, f64)>) -> Book {
        Book {
            id: Uuid::new_v4(),
            title: title.to_string(),
            author: "Author".to_string(),
            description: String::new(),
            path: PathBuf::from(format!("{title}.epub")),
            size: 1,
            modified: None,
            fixed_layout: fixed,
            is_kepub: true,
            drm: false,
            series: series.and_then(|(n, num)| BookSeries::new(n, num)),
        }
    }

    #[test]
    fn stacks_manga_series_and_pulls_out_active_volume() {
        let b1 = sample("Blame 01", true, Some(("Blame!", 1.0)));
        let b2 = sample("Blame 02", true, Some(("Blame!", 2.0)));
        let b3 = sample("Blame 03", true, Some(("Blame!", 3.0)));
        let novel1 = sample("Dune 1", false, Some(("Dune", 1.0)));
        let novel2 = sample("Dune 2", false, Some(("Dune", 2.0)));
        let pair1 = sample("Duo 1", true, Some(("Duo", 1.0)));
        let pair2 = sample("Duo 2", true, Some(("Duo", 2.0)));

        let mut states = HashMap::new();
        states.insert(
            b2.id.to_string(),
            Progress {
                percent: 42.0,
                status: "Reading".to_string(),
                updated: 200,
                ..Progress::default()
            },
        );
        states.insert(
            pair1.id.to_string(),
            Progress {
                percent: 15.0,
                status: "Reading".to_string(),
                updated: 100,
                ..Progress::default()
            },
        );

        let books = vec![b3.clone(), b1.clone(), b2.clone(), novel1, novel2, pair1.clone(), pair2.clone()];
        let items = group_shelf(&books, &states);

        assert!(matches!(items[0], ShelfItem::Book(b, _) if b.id == b2.id));
        assert!(matches!(items[1], ShelfItem::Book(b, _) if b.id == pair1.id));

        let stack = items.iter().find_map(|item| match item {
            ShelfItem::Stack { series, books, .. } => Some((series.as_str(), books.len(), books[0].0.id, books[1].0.id)),
            _ => None,
        });
        assert_eq!(stack, Some(("Blame!", 2, b1.id, b3.id)));

        assert!(items.iter().any(|item| matches!(item, ShelfItem::Book(b, _) if b.id == pair2.id)));
        let stack_count = items.iter().filter(|i| matches!(i, ShelfItem::Stack { .. })).count();
        assert_eq!(stack_count, 1);
    }

    #[test]
    fn nav_points_handles_bounds_and_multibyte() {
        let html = r###"<nav><a id="x">No href</a><a href=é>Bad</a><a
href='ch1.xhtml'><b>Ch 1</b></a><article><a href="ch2.xhtml">Ch 2</a></article></nav>"###;
        assert_eq!(
            nav_points(html),
            vec![
                ("ch1.xhtml".to_string(), "Ch 1".to_string()),
                ("ch2.xhtml".to_string(), "Ch 2".to_string()),
            ]
        );
    }
}
