use epub::doc::EpubDoc;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;
use walkdir::WalkDir;

use crate::{
    auth::public_base,
    kobo::library::models::DownloadUrl,
};

pub const TRASH: &str = ".kopen-trash";
const SYNCED: &str = "epub";
const UNSYNCED: [&str; 3] = ["cbz", "cbr", "pdf"];

#[derive(Debug, Clone)]
pub struct BookSeries {
    pub name: String,
    pub number: f64,
}

impl BookSeries {
    pub fn new(name: &str, number: f64) -> Option<Self> {
        let name = name.trim();

        if name.is_empty() {
            return None;
        }

        Some(Self {
            name: name.to_string(),
            number,
        })
    }
}

#[derive(Debug, Clone)]
pub struct Book {
    pub id: Uuid,
    pub title: String,
    pub author: String,
    pub description: String,
    pub path: PathBuf,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub fixed_layout: bool,
    pub is_kepub: bool,
    pub drm: bool,
    pub series: Option<BookSeries>,
}

impl Book {
    pub fn format(&self) -> &'static str {
        if self.is_kepub {
            "KEPUB"
        } else {
            "EPUB"
        }
    }

    pub fn formats(&self) -> &'static [&'static str] {
        match (self.fixed_layout, self.is_kepub) {
            (true, _) => &["EPUB3FL"],
            (false, true) => &["KEPUB"],
            (false, false) => &["EPUB3", "EPUB"],
        }
    }

    pub fn filename(&self) -> String {
        file_name(&self.path)
    }

    pub fn download_urls(&self) -> Vec<DownloadUrl> {
        self.formats()
            .iter()
            .map(|format| self.download_url(format))
            .collect()
    }

    pub fn download_url(&self, format: &str) -> DownloadUrl {
        DownloadUrl {
            Format: format.to_string(),
            Size: self.size,
            Url: format!(
                "{}/{}/download/{book_id}/{book_format}/{filename}",
                public_base(),
                crate::accounts::token(),
                book_id = self.id,
                book_format = format,
                filename = self.filename().replace(" ", "_")
            ),
            Platform: "Generic".to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct LibraryState {
    pub path: String,
    pub books: Arc<Vec<Book>>,
    pub version: u64,
}

impl LibraryState {
    pub fn empty(library_path: &str) -> Self {
        Self {
            path: library_path.to_string(),
            books: Arc::new(Vec::new()),
            version: version(&[]),
        }
    }

    pub fn find_book_by_id(&self, id: &str) -> Option<&Book> {
        let id = id.parse::<Uuid>().ok()?;
        self.books
            .iter()
            .find(|book| book.id == id)
            .filter(|book| super::owners::visible(&book.path) && !super::lending::hidden(&book.id))
    }
}

pub fn book_id(seed: &str) -> Uuid {
    const OFFSET_BASIS: u128 = 0x6c62272e07bb014262b821756295c58d;
    const PRIME: u128 = 0x0000000001000000000000000000013b;

    let mut hash = OFFSET_BASIS;
    for byte in seed.as_bytes() {
        hash ^= *byte as u128;
        hash = hash.wrapping_mul(PRIME);
    }

    Uuid::from_u128(hash)
}

pub fn version(books: &[Book]) -> u64 {
    const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = OFFSET_BASIS;
    for book in books {
        let size = book.size.to_le_bytes();
        let modified = book
            .modified
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
            .to_le_bytes();

        for bytes in [book.id.as_bytes(), size.as_slice(), modified.as_slice()] {
            for byte in bytes {
                hash ^= *byte as u64;
                hash = hash.wrapping_mul(PRIME);
            }
        }
    }

    hash
}

pub struct ScanResult {
    pub books: Vec<Book>,
    pub unreadable: usize,
    pub walk_errors: usize,
}

pub fn scan(library_path: &str, previous: &[Book]) -> ScanResult {
    let mut books = Vec::new();
    let mut unreadable = 0;
    let mut walk_errors = 0;
    let mut skipped: BTreeMap<String, usize> = BTreeMap::new();

    let known: HashMap<&Path, &Book> = previous
        .iter()
        .map(|book| (book.path.as_path(), book))
        .collect();

    for entry in WalkDir::new(library_path)
        .into_iter()
        .filter_entry(|entry| entry.depth() == 0 || !hidden(entry))
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                walk_errors += 1;
                tracing::warn!("library walk error: {error}");
                continue;
            }
        };

        if entry.file_type().is_dir() {
            continue;
        }
        let format = extension(entry.path());

        if format != SYNCED {
            if UNSYNCED.contains(&format.as_str()) {
                *skipped.entry(format).or_default() += 1;
            }

            continue;
        }

        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(error) => {
                walk_errors += 1;
                tracing::warn!("library metadata error for {}: {error}", entry.path().display());
                continue;
            }
        };

        let size = metadata.len();
        let modified = metadata.modified().ok();

        if let Some(book) = known.get(entry.path()) {
            if book.size == size && book.modified == modified {
                books.push((*book).clone());
                continue;
            }
        }

        let parsed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            read_book(entry.path(), size, modified)
        }));

        match parsed {
            Ok(Some(book)) => books.push(book),
            Ok(None) => unreadable += 1,
            Err(_) => {
                unreadable += 1;
                tracing::warn!("epub at {} panicked while parsing", entry.path().display());
            }
        }
    }

    tracing::info!(
        "loaded {} books from {} ({} unreadable, {} not synced{})",
        books.len(),
        library_path,
        unreadable,
        skipped.values().sum::<usize>(),
        breakdown(&skipped)
    );

    super::edits::apply(&mut books);

    ScanResult {
        books,
        unreadable,
        walk_errors,
    }
}

fn extension(path: &Path) -> String {
    path.extension()
        .map(|extension| extension.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default()
}

fn breakdown(skipped: &BTreeMap<String, usize>) -> String {
    if skipped.is_empty() {
        return String::new();
    }

    let formats: Vec<String> = skipped
        .iter()
        .map(|(format, count)| format!("{format} {count}"))
        .collect();

    format!(": {}", formats.join(", "))
}

fn read_book(path: &Path, size: u64, modified: Option<SystemTime>) -> Option<Book> {
    let epub = match EpubDoc::new(path) {
        Ok(epub) => epub,
        Err(error) => {
            tracing::warn!("failed to load epub at {}: {error:?}", path.display());
            return None;
        }
    };

    let title = epub.get_title().unwrap_or_else(|| "Untitled".to_string());
    let author = meta(&epub, "creator").unwrap_or_else(|| "Unknown author".to_string());
    let description = meta(&epub, "description").unwrap_or_default();
    let fixed_layout = meta(&epub, "rendition:layout").is_some_and(|value| value == "pre-paginated");

    let filename = file_name(path);
    let id = book_id(&format!("{title}|{author}|{filename}"));
    let series = series_of(&epub).or_else(|| series_from_title(&title));

    Some(Book {
        id,
        title,
        author,
        description,
        path: path.to_path_buf(),
        size,
        modified,
        fixed_layout,
        is_kepub: filename.ends_with(".kepub.epub"),
        drm: has_drm(path),
        series,
    })
}

// Adobe ADEPT, Readium LCP or other encrypted content. Font obfuscation alone is fine.
pub fn has_drm(path: &Path) -> bool {
    let Ok(file) = std::fs::File::open(path) else {
        return false;
    };
    let Ok(mut zip) = zip::ZipArchive::new(file) else {
        return false;
    };

    if zip.by_name("META-INF/rights.xml").is_ok() || zip.by_name("META-INF/license.lcpl").is_ok() {
        return true;
    }

    let Ok(mut entry) = zip.by_name("META-INF/encryption.xml") else {
        return false;
    };
    let mut xml = String::new();
    if std::io::Read::read_to_string(&mut entry, &mut xml).is_err() {
        return false;
    }

    xml.split("Algorithm=\"").skip(1).any(|rest| {
        let algorithm = rest.split('"').next().unwrap_or_default();
        !(algorithm.contains("obfuscation") || algorithm.contains("fonts") || algorithm.ends_with("/2008/embedding") || algorithm.ends_with("pdf/enc#RC"))
    })
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn meta<R: std::io::Read + std::io::Seek>(epub: &EpubDoc<R>, key: &str) -> Option<String> {
    epub.mdata(key)
        .map(|item| item.value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn series_of<R: std::io::Read + std::io::Seek>(epub: &EpubDoc<R>) -> Option<BookSeries> {
    if let Some(name) = meta(epub, "calibre:series") {
        let number = meta(epub, "calibre:series_index")
            .and_then(|index| index.parse::<f64>().ok())
            .unwrap_or(1.0);

        if let Some(series) = BookSeries::new(&name, number) {
            return Some(series);
        }
    }

    for item in &epub.metadata {
        if item.property != "belongs-to-collection" {
            continue;
        }

        let kind = item.refinement("collection-type").map(|kind| kind.value.trim());
        if kind.is_some_and(|kind| kind != "series") {
            continue;
        }

        let number = item
            .refinement("group-position")
            .and_then(|position| position.value.trim().parse::<f64>().ok())
            .unwrap_or(1.0);

        if let Some(series) = BookSeries::new(&item.value, number) {
            return Some(series);
        }
    }

    None
}

fn series_from_title(title: &str) -> Option<BookSeries> {
    let trimmed = title.trim();
    let lower = trimmed.to_lowercase();

    for marker in ["volume", "vol.", "vol", "v"] {
        let Some(index) = lower.rfind(marker) else {
            continue;
        };

        if !trimmed.is_char_boundary(index) {
            continue;
        }

        let (head, tail) = trimmed.split_at(index);
        if !matches!(head.chars().last(), Some(' ') | Some('-') | Some('_')) {
            continue;
        }

        let rest = tail[marker.len()..]
            .trim_start()
            .trim_start_matches(['.', ',', ' ', '-', '_']);
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();

        if digits.is_empty() || digits.len() > 3 {
            continue;
        }

        let name = head.trim_end_matches([' ', '-', '_']);
        if name.is_empty() {
            continue;
        }

        let Ok(number) = digits.parse::<f64>() else {
            continue;
        };

        return BookSeries::new(name, number);
    }

    None
}

static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn refresh(library: Arc<Mutex<LibraryState>>) {
    let _refresh_guard = REFRESH.lock().await;
    let (path, previous) = {
        let state = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        (state.path.clone(), state.books.clone())
    };

    let previous_count = previous.len();
    let known: HashSet<Uuid> = previous.iter().map(|book| book.id).collect();

    let scanned = match tokio::task::spawn_blocking(move || scan(&path, &previous)).await {
        Ok(scanned) => scanned,
        Err(error) => {
            tracing::warn!("library scan failed: {error}");
            return;
        }
    };

    let ScanResult {
        books,
        unreadable,
        walk_errors,
    } = scanned;

    let version = version(&books);
    let count = books.len();
    let unsafe_to_prune =
        walk_errors > 0 || unreadable > 0 || (count == 0 && previous_count > 0);
    let kept: Option<HashSet<String>> = (!unsafe_to_prune)
        .then(|| books.iter().map(|book| book.id.to_string()).collect());
    let added: Vec<Book> = books
        .iter()
        .filter(|book| !known.contains(&book.id))
        .cloned()
        .collect();

    let prune_path = {
        let mut state = library
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.books = Arc::new(books);
        state.version = version;
        state.path.clone()
    };

    tracing::info!("library refreshed: {} books", count);

    let to_index = {
        let state = library.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        Arc::clone(&state.books)
    };
    tokio::task::spawn_blocking(move || crate::library::fulltext::index(&to_index));

    if let Some(kept) = kept {
        tokio::task::spawn_blocking(move || {
            let removed = crate::library::progress::prune(&prune_path, &kept);

            if removed > 0 {
                tracing::info!("progress: removed {removed} entr(y/ies) of books that are gone");
            }
        });
    } else {
        tracing::warn!(
            "progress: skipping prune (books={count}, previous={previous_count}, unreadable={unreadable}, walk_errors={walk_errors})"
        );
    }

    if !added.is_empty() {
        tokio::task::spawn_blocking(move || {
            for book in &added {
                crate::kobo::covers::prewarm(book);
            }
        });
    }
}

fn hidden(entry: &walkdir::DirEntry) -> bool {
    entry
        .file_name()
        .to_str()
        .is_some_and(|name| name.starts_with('.'))
}

pub async fn retire(library_path: &str, path: &Path) -> std::io::Result<Option<PathBuf>> {
    if std::env::var("LIBRARY_TRASH").as_deref() == Ok("off") {
        tokio::fs::remove_file(path).await?;
        return Ok(None);
    }

    let trash = Path::new(library_path).join(TRASH);
    tokio::fs::create_dir_all(&trash).await?;

    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let target = unique(&trash, &name).await;

    match tokio::fs::rename(path, &target).await {
        Ok(()) => {}
        Err(_) => {
            tokio::fs::copy(path, &target).await?;
            tokio::fs::remove_file(path).await?;
        }
    }

    // a rename keeps the mtime the book had in the library, but TRASH_DAYS counts from the delete
    let touched = match tokio::fs::File::open(&target).await {
        Ok(file) => file.set_modified(SystemTime::now()).await,
        Err(error) => Err(error),
    };

    if let Err(error) = touched {
        let temp = target.with_extension(format!("{}.touch", Uuid::new_v4().simple()));
        let copied = tokio::fs::copy(&target, &temp).await;
        match copied {
            Ok(_) => {
                if let Err(rename_err) = tokio::fs::rename(&temp, &target).await {
                    let _ = tokio::fs::remove_file(&temp).await;
                    tracing::warn!("cannot touch {}: {error}; fallback rename failed: {rename_err}", target.display());
                }
            }
            Err(copy_err) => {
                let _ = tokio::fs::remove_file(&temp).await;
                tracing::warn!("cannot touch {}: {error}; fallback copy failed: {copy_err}", target.display());
            }
        }
    }

    Ok(Some(target))
}

pub async fn unique(dir: &Path, name: &str) -> PathBuf {
    let candidate = dir.join(name);

    if !tokio::fs::try_exists(&candidate).await.unwrap_or(false) {
        return candidate;
    }

    let path = Path::new(name);
    let stem = path
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default();
    let extension = path
        .extension()
        .map(|extension| extension.to_string_lossy().into_owned())
        .unwrap_or_default();

    for number in 2..1000 {
        let candidate = dir.join(format!("{stem} ({number}).{extension}"));

        if !tokio::fs::try_exists(&candidate).await.unwrap_or(false) {
            return candidate;
        }
    }

    candidate
}
