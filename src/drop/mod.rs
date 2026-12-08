mod kcc;
pub mod pending;

use std::{
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

use axum::{
    extract::{multipart::Field, DefaultBodyLimit, Multipart, Query, State},
    http::{header, HeaderMap, Uri},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Router,
};
use serde::Deserialize;
use tokio::{io::AsyncWriteExt, sync::Semaphore};
use tracing::{info, warn};
use uuid::Uuid;

use crate::{
    library::models::{refresh, unique, LibraryState},
};

const PAGE: &str = include_str!("drop.html");
const STYLE_SHEET: &str = include_str!("oat.min.css");
const PAGE_STYLE: &str = include_str!("page.css");
const APP_JS: &str = include_str!("app.js");
const ICON: &[u8] = include_bytes!("favicon.ico");
const ICON_SMALL: &[u8] = include_bytes!("favicon-32.png");
const ICON_TOUCH: &[u8] = include_bytes!("apple-touch-icon.png");

const MAX_UPLOAD: usize = 512 * 1024 * 1024;
const DEFAULT_JOBS: usize = 2;

#[derive(Deserialize)]
pub(crate) struct Status {
    pub(crate) status: Option<String>,
    pub(crate) step: Option<String>,
}

enum Kind {
    Book,
    Manga,
}

struct Part {
    name: String,
    path: PathBuf,
    size: u64,
}

pub fn kcc_available() -> bool {
    kcc::available()
}

pub fn create_drop_router(prefix: &str) -> Router<Arc<Mutex<LibraryState>>> {
    Router::new()
        .route("/drop", get(drop_page))
        .route("/upload", post(upload))
        .route("/share", post(share))
        .route("/style.css", get(style))
        .route("/page.css", get(page_style))
        .route("/app.js", get(app_js))
        .route("/favicon.ico", get(icon))
        .route("/favicon-32.png", get(icon_small))
        .route("/apple-touch-icon.png", get(icon_touch))
        .route(&format!("{prefix}/drop"), get(page))
        .route(&format!("{prefix}/drop/upload"), post(page_upload))
        .layer(DefaultBodyLimit::max(MAX_UPLOAD))
}

async fn drop_page(headers: HeaderMap, Query(status): Query<Status>) -> Response {
    if !authorised(&headers) {
        return Redirect::to("/").into_response();
    }

    Html(render("/upload", status.status.as_deref())).into_response()
}

async fn page(Query(status): Query<Status>) -> Html<String> {
    Html(render(
        &format!("/{}/drop/upload", crate::accounts::token()),
        status.status.as_deref(),
    ))
}

async fn upload(
    State(library): State<Arc<Mutex<LibraryState>>>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    if !authorised(&headers) {
        return Redirect::to("/").into_response();
    }

    receive(library, multipart, "/drop").await
}

/// Files shared from a phone through the installed web app.
async fn share(
    State(library): State<Arc<Mutex<LibraryState>>>,
    headers: HeaderMap,
    multipart: Multipart,
) -> Response {
    if !authorised(&headers) {
        return Redirect::to("/").into_response();
    }

    receive(library, multipart, "/store/add").await
}

async fn page_upload(
    State(library): State<Arc<Mutex<LibraryState>>>,
    multipart: Multipart,
) -> Response {
    receive(library, multipart, &format!("/{}/drop", crate::accounts::token())).await
}

async fn receive(
    library: Arc<Mutex<LibraryState>>,
    mut multipart: Multipart,
    back: &str,
) -> Response {
    let queued = match crate::accounts::upload_mode() {
        Some(crate::accounts::Upload::Direct) => false,
        Some(crate::accounts::Upload::Queued) => true,
        None => return redirect(back, &["forbidden"]),
    };

    let library_path = if queued {
        let dir = pending::folder_for_me();
        if let Err(error) = tokio::fs::create_dir_all(&dir).await {
            warn!("cannot create {}: {error}", dir.display());
            return redirect(back, &["write"]);
        }
        dir.to_string_lossy().into_owned()
    } else {
        let library = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        library.path.clone()
    };

    let work = WorkDir::new();

    if let Err(error) = tokio::fs::create_dir_all(work.path()).await {
        warn!("cannot create {}: {error}", work.path().display());
        return redirect(back, &["write"]);
    }

    let mut parts: Vec<Part> = Vec::new();
    let mut profile = kcc::DEFAULT_PROFILE.to_string();
    let mut interrupted = false;

    loop {
        let field = match multipart.next_field().await {
            Ok(Some(field)) => field,
            Ok(None) => break,
            Err(error) => {
                warn!("upload interrupted reading multipart stream: {error}");
                interrupted = true;
                break;
            }
        };
        let name = field.name().unwrap_or_default().to_string();

        match name.as_str() {
            "profile" => match field.text().await {
                Ok(value) => profile = value,
                Err(error) => {
                    warn!("upload interrupted reading profile field: {error}");
                    interrupted = true;
                    break;
                }
            },
            "file" => {
                let file_name = field.file_name().unwrap_or_default().to_string();
                let index = parts.len();
                let local = safe_name(&file_name).unwrap_or_else(|| format!("part-{index}"));
                let path = work.path().join(format!("{index}-{local}"));

                match save(field, &path).await {
                    Ok(0) => {
                        let _ = tokio::fs::remove_file(&path).await;
                    }
                    Ok(size) => parts.push(Part {
                        name: file_name,
                        path,
                        size,
                    }),
                    Err(error) => {
                        warn!("upload interrupted while reading {file_name}: {error}");
                        interrupted = true;
                    }
                }
            }
            _ => {}
        }
    }

    if interrupted {
        return redirect(back, &["read"]);
    }

    if parts.is_empty() {
        return redirect(back, &["empty"]);
    }

    if let Some(limit) = crate::library::owners::quota() {
        let me = crate::accounts::current().map(|w| w.id).unwrap_or_default();
        let waiting = folder_size(&pending::folder_for_me());
        let incoming: u64 = parts.iter().map(|p| p.size).sum();
        if crate::library::owners::used_by(&me) + waiting + incoming > limit {
            return redirect(back, &["quota"]);
        }
    }

    let owner = (!queued).then(|| crate::accounts::current().map(|w| w.id)).flatten();
    let mut codes = Vec::with_capacity(parts.len());

    for part in parts {
        codes.push(store(&library_path, work.path(), part, &profile, owner.as_deref()).await);
    }

    drop(work);

    if queued {
        for code in codes.iter_mut() {
            if matches!(*code, "ok" | "converted") {
                *code = "queued";
            }
        }
    } else {
        refresh(library).await;
    }
    redirect(back, &codes)
}

async fn store(
    library_path: &str,
    work: &Path,
    part: Part,
    profile: &str,
    owner: Option<&str>,
) -> &'static str {
    let Some(name) = safe_name(&part.name) else {
        return "format";
    };

    match classify(&name) {
        Some(Kind::Book) => {
            let target = unique(Path::new(library_path), &name).await;

            match atomic_copy(&part.path, &target).await {
                Ok(_) => {
                    if let Some(user) = owner {
                        crate::library::owners::record(&target, user);
                    }
                    info!("dropped {} ({} bytes)", target.display(), part.size);
                    "ok"
                }
                Err(error) => write_failure(&target, &error),
            }
        }
        Some(Kind::Manga) => {
            if !kcc::available() {
                return "kcc_missing";
            }

            if kcc::profile(profile).is_none() {
                return "profile";
            }

            convert(library_path, work, &part.path, &name, profile, owner).await
        }
        None => "format",
    }
}

async fn convert(
    library_path: &str,
    work: &Path,
    input: &Path,
    name: &str,
    profile: &str,
    owner: Option<&str>,
) -> &'static str {
    let suffix = kcc::extension(profile);
    let raw_stem = stem(name);
    let cleaned = clean_title(&raw_stem);
    let title = if cleaned.is_empty() || cleaned.starts_with('.') {
        let fallback = raw_stem.trim_matches(|c: char| c == '.' || c.is_whitespace());
        if fallback.is_empty() {
            "manga".to_string()
        } else {
            fallback.to_string()
        }
    } else {
        cleaned
    };
    let output = work.join(format!("{title}{suffix}"));

    let author = kcc::author(&series(&title), input).await;

    if let Some(author) = author.as_deref() {
        info!("{name}: author {author}");
    }

    let Ok(permit) = jobs().acquire().await else {
        return "write";
    };

    let converted = kcc::convert(input, &output, profile, &title, author.as_deref()).await;
    drop(permit);

    if let Err(error) = converted {
        warn!("{name}: {error}");

        return if error.contains("timed out") {
            "timeout"
        } else {
            "kcc_failed"
        };
    }

    let target = unique(Path::new(library_path), &format!("{title}{suffix}")).await;

    match atomic_copy(&output, &target).await {
        Ok(bytes) => {
            if let Some(user) = owner {
                crate::library::owners::record(&target, user);
            }
            info!(
                "converted {name} -> {} ({bytes} bytes, profile {profile})",
                target.display()
            );

            "converted"
        }
        Err(error) => write_failure(&target, &error),
    }
}

pub(crate) async fn atomic_copy(src: &Path, target: &Path) -> std::io::Result<u64> {
    let part = target.with_extension(format!("{}.part", Uuid::new_v4().simple()));
    let bytes = match tokio::fs::copy(src, &part).await {
        Ok(bytes) => bytes,
        Err(error) => {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(error);
        }
    };

    if let Err(error) = tokio::fs::rename(&part, target).await {
        let _ = tokio::fs::remove_file(&part).await;
        return Err(error);
    }

    Ok(bytes)
}

fn write_failure(target: &Path, error: &std::io::Error) -> &'static str {
    warn!("cannot write {}: {error}", target.display());

    if error.kind() == std::io::ErrorKind::ReadOnlyFilesystem {
        "readonly"
    } else {
        "write"
    }
}

fn redirect(back: &str, codes: &[&str]) -> Response {
    Redirect::to(&format!("{back}?status={}", codes.join(","))).into_response()
}

fn jobs() -> &'static Semaphore {
    static JOBS: OnceLock<Semaphore> = OnceLock::new();

    JOBS.get_or_init(|| {
        let permits = std::env::var("KCC_JOBS")
            .ok()
            .and_then(|value| value.trim().parse::<usize>().ok())
            .filter(|value| *value > 0)
            .unwrap_or(DEFAULT_JOBS);

        Semaphore::new(permits)
    })
}

pub(crate) fn authorised(_headers: &HeaderMap) -> bool {
    crate::accounts::current().is_some()
}

async fn style() -> Response {
    asset(STYLE_SHEET.as_bytes(), "text/css; charset=utf-8")
}

async fn page_style() -> Response {
    asset(PAGE_STYLE.as_bytes(), "text/css; charset=utf-8")
}

async fn app_js() -> Response {
    asset(APP_JS.as_bytes(), "text/javascript; charset=utf-8")
}

async fn icon(uri: Uri) -> Response {
    icon_asset(ICON, "image/x-icon", uri.query().is_some())
}

async fn icon_small(uri: Uri) -> Response {
    icon_asset(ICON_SMALL, "image/png", uri.query().is_some())
}

async fn icon_touch(uri: Uri) -> Response {
    icon_asset(ICON_TOUCH, "image/png", uri.query().is_some())
}

fn icon_asset(bytes: &'static [u8], content_type: &'static str, versioned: bool) -> Response {
    let cache = if versioned {
        "public, max-age=31536000, immutable"
    } else {
        "public, max-age=86400"
    };

    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, cache),
        ],
        bytes,
    )
        .into_response()
}

fn asset(bytes: &'static [u8], content_type: &'static str) -> Response {
    (
        [
            (header::CONTENT_TYPE, content_type),
            (header::CACHE_CONTROL, "public, max-age=31536000, immutable"),
        ],
        bytes,
    )
        .into_response()
}

async fn save(mut field: Field<'_>, path: &Path) -> io::Result<u64> {
    let mut file = tokio::fs::File::create(path).await?;
    let mut size = 0u64;

    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|error| io::Error::other(error.to_string()))?
    {
        file.write_all(&chunk).await?;
        size += chunk.len() as u64;
    }

    file.flush().await?;
    Ok(size)
}

struct WorkDir(PathBuf);

impl WorkDir {
    fn new() -> Self {
        Self(std::env::temp_dir().join(format!("kopen-{}-{}", std::process::id(), Uuid::new_v4().simple())))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(crate) fn safe_name(name: &str) -> Option<String> {
    if name.contains('/') || name.contains('\\') || name.starts_with('.') {
        return None;
    }

    Some(Path::new(name).file_name()?.to_string_lossy().to_string())
}

fn classify(name: &str) -> Option<Kind> {
    let name = name.to_lowercase();

    if name.ends_with(".epub") {
        Some(Kind::Book)
    } else if name.ends_with(".cbz") || name.ends_with(".pdf") {
        Some(Kind::Manga)
    } else {
        None
    }
}

fn stem(name: &str) -> String {
    Path::new(name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_else(|| name.to_string())
}

fn clean_title(title: &str) -> String {
    let mut cleaned = String::with_capacity(title.len());
    let mut depth = 0usize;

    for character in title.chars() {
        match character {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            '_' if depth == 0 => cleaned.push(' '),
            _ if depth == 0 => cleaned.push(character),
            _ => {}
        }
    }

    let cleaned = cleaned.trim_end_matches(|c: char| c == '.' || c.is_whitespace());

    cleaned.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn series(title: &str) -> String {
    let tokens: Vec<&str> = title.split_whitespace().collect();

    for (index, token) in tokens.iter().enumerate() {
        if index == 0 {
            continue;
        }

        let lowered = token.to_lowercase();
        let bare = lowered.trim_end_matches('.');
        let number = bare
            .strip_prefix('#')
            .or_else(|| bare.strip_prefix("chapter"))
            .or_else(|| bare.strip_prefix("volume"))
            .or_else(|| bare.strip_prefix("vol"))
            .or_else(|| bare.strip_prefix('v'));

        let next_is_number = tokens
            .get(index + 1)
            .is_some_and(|next| next.chars().all(|c| c.is_ascii_digit()));

        let is_marker = match number {
            Some(rest) => {
                (!rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()))
                    || (rest.is_empty() && next_is_number)
            }
            None => false,
        };

        if is_marker {
            return tokens[..index].join(" ");
        }
    }

    title.to_string()
}

fn controls() -> String {
    if !kcc::available() {
        return "<p class=\"hint\">CBZ and PDF need an image built with KCC. EPUB works either way.</p>"
            .to_string();
    }

    let mut groups: Vec<(&str, String)> = Vec::new();

    for (code, label, group) in kcc::PROFILES {
        let selected = if *code == kcc::DEFAULT_PROFILE {
            " selected"
        } else {
            ""
        };
        let option = format!("<option value=\"{code}\"{selected}>{label}</option>");

        match groups.iter_mut().position(|entry| entry.0 == *group) {
            Some(index) => groups[index].1.push_str(&option),
            None => groups.push((*group, option)),
        }
    }

    let mut html = String::from(
        "<div class=\"field\"><span>E-reader for CBZ and PDF</span><select name=\"profile\">",
    );

    for (group, options) in groups {
        html.push_str(&format!("<optgroup label=\"{group}\">{options}</optgroup>"));
    }

    html.push_str("</select></div>");
    html
}

fn message(code: &str) -> Option<(&'static str, &'static str)> {
    match code {
        "quota" => Some(("error", "This would go over your storage limit. Ask an admin for more room.")),
        "queued" => Some(("ok", "Sent for review. It joins the library once an admin approves it.")),
        "forbidden" => Some(("error", "You cannot add books on this server. Ask an admin.")),
        "ok" => Some(("ok", "Book added. It appears on the reader after the next sync.")),
        "converted" => Some((
            "ok",
            "Converted and added. It appears on the reader after the next sync.",
        )),
        "format" => Some(("error", "Only .epub, .cbz and .pdf, please.")),
        "profile" => Some(("error", "Unknown e-reader.")),
        "empty" => Some(("error", "No file was attached.")),
        "read" => Some(("error", "The upload was interrupted.")),
        "write" => Some(("error", "A file could not be saved.")),
        "kcc_missing" => Some((
            "error",
            "This image has no KCC, so CBZ and PDF cannot be converted. EPUB still works.",
        )),
        "kcc_failed" => Some((
            "error",
            "KCC could not convert a file. The container log has the reason.",
        )),
        "timeout" => Some(("error", "A conversion took too long and was stopped.")),
        "readonly" => Some((
            "error",
            "The library folder is mounted read-only. Mount it read-write to accept uploads.",
        )),
        _ => None,
    }
}

fn notices(status: Option<&str>) -> String {
    status
        .unwrap_or_default()
        .split(',')
        .filter_map(|code| message(code.trim()))
        .map(|(tone, text)| format!("<p class=\"notice {tone}\">{text}</p>"))
        .collect()
}

fn render(action: &str, status: Option<&str>) -> String {
    PAGE.replace("{{ACTION}}", action)
        .replace("{{CONTROLS}}", &controls())
        .replace("{{NOTICE}}", &notices(status))
}


fn folder_size(dir: &Path) -> u64 {
    std::fs::read_dir(dir)
        .map(|entries| entries.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum())
        .unwrap_or(0)
}

/// Add a book fetched by the server (an open-access download) as if the
/// current person had uploaded it: same rules, quota and review queue.
pub(crate) async fn add_file(library: Arc<Mutex<LibraryState>>, bytes: Vec<u8>, name: &str) -> &'static str {
    let queued = match crate::accounts::upload_mode() {
        Some(crate::accounts::Upload::Direct) => false,
        Some(crate::accounts::Upload::Queued) => true,
        None => return "forbidden",
    };
    if let Some(limit) = crate::library::owners::quota() {
        let me = crate::accounts::current().map(|w| w.id).unwrap_or_default();
        if crate::library::owners::used_by(&me) + folder_size(&pending::folder_for_me()) + bytes.len() as u64 > limit {
            return "quota";
        }
    }
    let library_path = if queued {
        let dir = pending::folder_for_me();
        if tokio::fs::create_dir_all(&dir).await.is_err() {
            return "write";
        }
        dir.to_string_lossy().into_owned()
    } else {
        library.lock().unwrap_or_else(|p| p.into_inner()).path.clone()
    };
    let work = WorkDir::new();
    if tokio::fs::create_dir_all(work.path()).await.is_err() {
        return "write";
    }
    let path = work.path().join("download");
    if tokio::fs::write(&path, &bytes).await.is_err() {
        return "write";
    }
    let part = Part { name: name.to_string(), path, size: bytes.len() as u64 };
    let owner = (!queued).then(|| crate::accounts::current().map(|w| w.id)).flatten();
    let code = store(&library_path, work.path(), part, kcc::DEFAULT_PROFILE, owner.as_deref()).await;
    drop(work);
    match code {
        "ok" | "converted" if queued => "queued",
        "ok" | "converted" => {
            refresh(library).await;
            code
        }
        other => other,
    }
}
