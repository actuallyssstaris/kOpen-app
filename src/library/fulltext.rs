// Search inside books. Each EPUB's text is pulled out once into
// DATA_DIR/text/{id}.txt and searched from there.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::json;

use super::models::{Book, LibraryState};
use crate::accounts::{self, data_dir};

const MAX_HITS: usize = 40;
const AROUND: usize = 90;

fn text_file(book: &Book) -> PathBuf {
    data_dir().join("text").join(format!("{}.txt", book.id))
}

/// Plain text of an EPUB, chapters in archive order.
fn extract(path: &Path) -> Option<String> {
    let mut zip = zip::ZipArchive::new(fs::File::open(path).ok()?).ok()?;
    let mut names: Vec<String> = zip
        .file_names()
        .filter_map(|n| n.ok().map(|n| n.into_owned()))
        .filter(|n| {
            let n = n.to_ascii_lowercase();
            n.ends_with(".xhtml") || n.ends_with(".html") || n.ends_with(".htm")
        })
        .collect();
    names.sort();
    let mut out = String::new();
    for name in names {
        let mut raw = String::new();
        let Ok(mut file) = zip.by_name(&name) else { continue };
        if file.size() > 8 * 1024 * 1024 || file.read_to_string(&mut raw).is_err() {
            continue;
        }
        strip(&raw, &mut out);
        out.push('\n');
    }
    Some(out)
}

/// Drop tags, keep words. Good enough for searching, not for showing a page.
fn strip(html: &str, out: &mut String) {
    let body = html.find("<body").map_or(html, |i| &html[i..]);
    let mut in_tag = false;
    let mut tag = String::new();
    let mut last_space = true;
    let mut entity = String::new();
    let mut in_entity = false;
    for c in body.chars() {
        if in_tag {
            if c != '>' {
                if tag.len() < 12 {
                    tag.push(c.to_ascii_lowercase());
                }
                continue;
            }
            in_tag = false;
            let name = tag.trim_start_matches('/').split(|c: char| !c.is_ascii_alphanumeric()).next().unwrap_or("").to_string();
            tag.clear();
            let block = matches!(name.as_str(), "p" | "div" | "br" | "li" | "td" | "tr" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "section" | "blockquote" | "title");
            {
                if block && !last_space {
                    out.push(' ');
                    last_space = true;
                }
            }
            continue;
        }
        if in_entity {
            if c == ';' || entity.len() > 8 {
                let ch = match entity.as_str() {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" | "#39" => '\'',
                    "nbsp" | "#160" => ' ',
                    _ => ' ',
                };
                if ch == ' ' {
                    if !last_space {
                        out.push(' ');
                        last_space = true;
                    }
                } else {
                    out.push(ch);
                    last_space = false;
                }
                in_entity = false;
                entity.clear();
            } else {
                entity.push(c);
            }
            continue;
        }
        match c {
            '<' => in_tag = true,
            '&' => in_entity = true,
            c if c.is_whitespace() => {
                if !last_space {
                    out.push(' ');
                    last_space = true;
                }
            }
            c => {
                out.push(c);
                last_space = false;
            }
        }
    }
}

/// Make sure every book has its text pulled out. Run after a scan.
pub fn index(books: &[Book]) {
    let _ = fs::create_dir_all(data_dir().join("text"));
    let mut made = 0;
    for book in books {
        let target = text_file(book);
        let fresh = fs::metadata(&target)
            .and_then(|m| m.modified())
            .ok()
            .zip(book.modified)
            .is_some_and(|(text, epub)| text >= epub);
        if fresh {
            continue;
        }
        if let Some(text) = extract(&book.path) {
            if fs::write(&target, text).is_ok() {
                made += 1;
            }
        }
    }
    if made > 0 {
        tracing::info!("search: indexed {made} book(s)");
    }
}

pub fn router() -> Router<Arc<Mutex<LibraryState>>> {
    Router::new().route("/api/search/text", get(search))
}

#[derive(Deserialize)]
struct SearchQuery {
    q: String,
}

fn boundary(text: &str, mut i: usize, forward: bool) -> usize {
    i = i.min(text.len());
    while !text.is_char_boundary(i) {
        if forward { i += 1 } else { i -= 1 }
    }
    i
}

async fn search(State(library): State<Arc<Mutex<LibraryState>>>, Query(query): Query<SearchQuery>) -> Response {
    if accounts::current().is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let needle = query.q.trim().to_lowercase();
    if needle.chars().count() < 3 {
        return Json(Vec::<()>::new()).into_response();
    }
    let books = {
        let state = library.lock().unwrap_or_else(|p| p.into_inner());
        super::owners::filter(&state.books)
    };

    let hits = accounts::blocking(move || {
        let mut hits = Vec::new();
        for book in books.iter() {
            let Ok(text) = fs::read_to_string(text_file(book)) else { continue };
            let lower = text.to_lowercase();
            let same = lower.len() == text.len();
            let (mut count, mut first) = (0usize, None);
            let mut from = 0;
            while let Some(at) = lower[from..].find(&needle) {
                let at = from + at;
                count += 1;
                first.get_or_insert(at);
                from = at + needle.len();
                if count >= 999 {
                    break;
                }
            }
            let Some(at) = first else { continue };
            let source = if same { &text } else { &lower };
            let start = boundary(source, at.saturating_sub(AROUND), false);
            let end = boundary(source, at + needle.len() + AROUND, true);
            let mark = boundary(source, at, false);
            let mark_end = boundary(source, at + needle.len(), true);
            hits.push(json!({
                "id": book.id.to_string(),
                "count": count,
                "before": format!("{}{}", if start > 0 { "…" } else { "" }, &source[start..mark]),
                "match": &source[mark..mark_end],
                "after": format!("{}{}", &source[mark_end..end], if end < source.len() { "…" } else { "" }),
            }));
            if hits.len() >= MAX_HITS {
                break;
            }
        }
        hits.sort_by(|a, b| b["count"].as_u64().cmp(&a["count"].as_u64()));
        hits
    })
    .await
    .unwrap_or_default();
    Json(hits).into_response()
}

#[cfg(test)]
mod tests {
    #[test]
    fn strips_tags() {
        let mut out = String::new();
        super::strip("<html><body><p>Hello&nbsp;<b>big</b>   world &amp; more</p></body></html>", &mut out);
        assert_eq!(out.trim(), "Hello big world & more");
    }
}
