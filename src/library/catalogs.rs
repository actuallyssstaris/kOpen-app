// openDrive: libraries that live elsewhere.
//
// OPDS catalogs (Palace, Standard Ebooks, Gutenberg, many public libraries)
// are browsed from here. Open-access books download straight into kOpen.
// Anything that must be borrowed opens on the library's own site, and files
// stay exactly as the library issues them.
//
// OverDrive libraries are searched through OverDrive's public catalog API
// when the server has partner keys (OVERDRIVE_CLIENT_KEY, _SECRET), and
// otherwise through a link to the library's own search page.

use std::{
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
    time::Duration,
};

use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{json, Value};

use super::{lending, models::LibraryState};
use crate::accounts;

type Lib = Arc<Mutex<LibraryState>>;

const MAX_FEED: usize = 4 * 1024 * 1024;
const MAX_BOOK: usize = 200 * 1024 * 1024;

pub fn router() -> Router<Lib> {
    Router::new()
        .route("/api/lending/opds", get(browse))
        .route("/api/lending/opds/get", post(fetch_book))
        .route("/api/lending/overdrive", get(overdrive))
        .route("/api/lending/archive", get(archive_search))
        .route("/api/lending/archive/get", post(archive_get))
}

fn bad(code: StatusCode, text: &str) -> Response {
    (code, text.to_string()).into_response()
}

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => !(v4.is_private() || v4.is_loopback() || v4.is_link_local()
            || v4.is_broadcast() || v4.is_unspecified() || v4.is_documentation()
            || v4.octets()[0] == 100 && (64..128).contains(&v4.octets()[1])),
        IpAddr::V6(v6) => !(v6.is_loopback() || v6.is_unspecified()
            || (v6.segments()[0] & 0xfe00) == 0xfc00 || (v6.segments()[0] & 0xffc0) == 0xfe80
            || v6.to_ipv4_mapped().is_some_and(|v4| !public_ip(IpAddr::V4(v4)))),
    }
}

/// Fetch a URL on the open internet only. The address is resolved once,
/// checked, and pinned so the request cannot be steered at this network.
async fn get_public(url: &Url, limit: usize) -> Result<(String, Vec<u8>, Url), String> {
    let mut url = url.clone();
    for _ in 0..5 {
        if !matches!(url.scheme(), "https" | "http") {
            return Err("Only web addresses.".into());
        }
        let host = url.host_str().ok_or("No host.")?.to_string();
        let port = url.port_or_known_default().unwrap_or(443);
        let addr: SocketAddr = tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|_| "Could not find that site.")?
            .find(|a| public_ip(a.ip()))
            .ok_or("That address is not on the public internet.")?;
        let client = reqwest::Client::builder()
            .resolve(&host, addr)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(if limit > MAX_FEED { 900 } else { 60 }))
            .user_agent("kOpen")
            .build()
            .map_err(|_| "Client error.")?;
        let mut resp = client
            .get(url.clone())
            .header("accept", "application/opds+json, application/atom+xml;q=0.9, */*;q=0.5")
            .send()
            .await
            .map_err(|_| "The library did not answer.")?;
        if resp.status().is_redirection() {
            let next = resp.headers().get("location").and_then(|v| v.to_str().ok()).ok_or("Bad redirect.")?;
            url = url.join(next).map_err(|_| "Bad redirect.")?;
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("The library said {}.", resp.status().as_u16()));
        }
        let kind = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let mut body = Vec::new();
        while let Some(chunk) = resp.chunk().await.map_err(|_| "Download broke off.")? {
            body.extend_from_slice(&chunk);
            if body.len() > limit {
                return Err("Too big.".into());
            }
        }
        return Ok((kind, body, url));
    }
    Err("Too many redirects.".into())
}

fn library(id: &str) -> Option<lending::Library> {
    lending::library(id)
}

#[derive(Default, serde::Serialize)]
struct Entry {
    title: String,
    author: String,
    summary: String,
    cover: String,
    /// A further feed to browse.
    nav: String,
    /// A free download (EPUB or PDF).
    open: String,
    open_type: String,
    /// Must be borrowed: open on the library's site.
    borrow: String,
}

struct Feed {
    title: String,
    entries: Vec<Entry>,
    next: String,
    search: String,
}

fn abs(base: &Url, href: &str) -> String {
    base.join(href).ok().filter(|u| matches!(u.scheme(), "https" | "http") || u.scheme() == "data" && href.starts_with("data:image/")).map(|u| u.to_string()).unwrap_or_default()
}

fn usable(kind: &str) -> bool {
    kind.contains("epub") || kind.contains("pdf") || kind.contains("cbz") || kind.contains("comicbook")
}

fn parse_atom(text: &str, base: &Url) -> Option<Feed> {
    let doc = roxmltree::Document::parse(text).ok()?;
    let root = doc.root_element();
    let child_text = |n: roxmltree::Node, name: &str| {
        n.children().find(|c| c.tag_name().name() == name).and_then(|c| c.text()).unwrap_or("").trim().to_string()
    };
    let mut feed = Feed { title: child_text(root, "title"), entries: vec![], next: String::new(), search: String::new() };
    for link in root.children().filter(|c| c.tag_name().name() == "link") {
        let href = abs(base, link.attribute("href").unwrap_or(""));
        match link.attribute("rel").unwrap_or("") {
            "next" => feed.next = href,
            "search" => feed.search = href,
            _ => {}
        }
    }
    for e in root.children().filter(|c| c.tag_name().name() == "entry") {
        let mut entry = Entry {
            title: child_text(e, "title"),
            summary: child_text(e, "summary").chars().take(400).collect(),
            author: e.children().filter(|c| c.tag_name().name() == "author").map(|a| child_text(a, "name"))
                .collect::<Vec<_>>().join(", "),
            ..Default::default()
        };
        if entry.summary.is_empty() {
            entry.summary = child_text(e, "content").chars().take(400).collect();
        }
        for link in e.children().filter(|c| c.tag_name().name() == "link") {
            let rel = link.attribute("rel").unwrap_or("");
            let kind = link.attribute("type").unwrap_or("");
            let href = abs(base, link.attribute("href").unwrap_or(""));
            if rel.contains("image/thumbnail") || (rel.contains("/image") && entry.cover.is_empty()) {
                entry.cover = href;
            } else if rel.ends_with("acquisition/open-access") || (rel == "http://opds-spec.org/acquisition" && usable(kind)) {
                if usable(kind) && (entry.open.is_empty() || kind.contains("epub")) {
                    entry.open = href;
                    entry.open_type = kind.to_string();
                }
            } else if rel.contains("acquisition") {
                entry.borrow = href;
            } else if kind.contains("opds-catalog") || kind.contains("atom") {
                entry.nav = href;
            } else if rel == "alternate" && kind.contains("html") && entry.borrow.is_empty() {
                entry.borrow = href;
            }
        }
        feed.entries.push(entry);
    }
    Some(feed)
}

fn parse_json(v: &Value, base: &Url) -> Feed {
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut feed = Feed { title: s(&v["metadata"]["title"]), entries: vec![], next: String::new(), search: String::new() };
    for l in v["links"].as_array().into_iter().flatten() {
        if l["rel"] == "next" {
            feed.next = abs(base, &s(&l["href"]));
        }
    }
    for n in v["navigation"].as_array().into_iter().flatten() {
        feed.entries.push(Entry { title: s(&n["title"]), nav: abs(base, &s(&n["href"])), ..Default::default() });
    }
    let groups = v["groups"].as_array().into_iter().flatten().flat_map(|g| g["publications"].as_array().into_iter().flatten());
    for p in v["publications"].as_array().into_iter().flatten().chain(groups) {
        let m = &p["metadata"];
        let author = match &m["author"] {
            Value::Array(a) => a.iter().map(|x| x["name"].as_str().or(x.as_str()).unwrap_or("").to_string()).collect::<Vec<_>>().join(", "),
            Value::Object(o) => o.get("name").and_then(|x| x.as_str()).unwrap_or("").to_string(),
            x => s(x),
        };
        let mut entry = Entry { title: s(&m["title"]), author, summary: s(&m["description"]).chars().take(400).collect(), ..Default::default() };
        for i in p["images"].as_array().into_iter().flatten().take(1) {
            entry.cover = abs(base, &s(&i["href"]));
        }
        for l in p["links"].as_array().into_iter().flatten() {
            let rel = s(&l["rel"]);
            let kind = s(&l["type"]);
            let href = abs(base, &s(&l["href"]));
            if rel.ends_with("acquisition/open-access") && usable(&kind) {
                entry.open = href;
                entry.open_type = kind;
            } else if rel.contains("acquisition") {
                entry.borrow = href;
            }
        }
        feed.entries.push(entry);
    }
    feed
}

fn same_site(a: &Url, b: &Url) -> bool {
    let root = |u: &Url| {
        let h = u.host_str().unwrap_or("");
        let parts: Vec<_> = h.rsplit('.').take(2).collect();
        parts.join(".")
    };
    root(a) == root(b)
}

#[derive(Deserialize)]
struct BrowseQuery {
    library: String,
    url: Option<String>,
    q: Option<String>,
}

async fn browse(Query(q): Query<BrowseQuery>) -> Response {
    if accounts::current().is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(lib) = library(&q.library).filter(|l| l.kind == "opds") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(home) = Url::parse(&lib.url) else {
        return bad(StatusCode::BAD_REQUEST, "The library's address is broken.");
    };
    let mut target = match q.url.as_deref() {
        Some(u) => match Url::parse(u) {
            Ok(u) if same_site(&u, &home) => u,
            _ => return bad(StatusCode::BAD_REQUEST, "That page is not part of this library."),
        },
        None => home.clone(),
    };
    if let Some(words) = q.q.as_deref().map(str::trim).filter(|w| !w.is_empty()) {
        target = match search_url(&target).await {
            Some(t) => Url::parse(&t.replace("{searchTerms}", &urlencode(words))).unwrap_or(target),
            None => return bad(StatusCode::BAD_REQUEST, "This catalog has no search."),
        };
    }
    let (kind, body, final_url) = match get_public(&target, MAX_FEED).await {
        Ok(r) => r,
        Err(e) => return bad(StatusCode::BAD_GATEWAY, &e),
    };
    let text = String::from_utf8_lossy(&body);
    let feed = if kind.contains("json") {
        match serde_json::from_str::<Value>(&text) {
            Ok(v) => parse_json(&v, &final_url),
            Err(_) => return bad(StatusCode::BAD_GATEWAY, "The catalog sent something unreadable."),
        }
    } else {
        match parse_atom(&text, &final_url) {
            Some(f) => f,
            None => return bad(StatusCode::BAD_GATEWAY, "The catalog sent something unreadable."),
        }
    };
    Json(json!({
        "title": if feed.title.is_empty() { lib.name } else { feed.title },
        "url": final_url.to_string(), "next": feed.next, "search": !feed.search.is_empty(),
        "entries": feed.entries,
    }))
    .into_response()
}

fn urlencode(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// The feed's search template, following an OpenSearch description if needed.
async fn search_url(feed: &Url) -> Option<String> {
    let (_, body, base) = get_public(feed, MAX_FEED).await.ok()?;
    let text = String::from_utf8_lossy(&body);
    let doc = roxmltree::Document::parse(&text).ok()?;
    let link = doc.root_element().children().find(|c| c.tag_name().name() == "link" && c.attribute("rel") == Some("search"))?;
    let href = abs(&base, link.attribute("href")?);
    if href.contains("{searchTerms}") {
        return Some(href);
    }
    let desc = Url::parse(&href).ok()?;
    let (_, body, base) = get_public(&desc, MAX_FEED).await.ok()?;
    let text = String::from_utf8_lossy(&body);
    let doc = roxmltree::Document::parse(&text).ok()?;
    let url = doc.descendants().filter(|n| n.tag_name().name() == "Url")
        .find(|n| n.attribute("type").is_some_and(|t| t.contains("atom")))
        .or_else(|| doc.descendants().find(|n| n.tag_name().name() == "Url"))?;
    Some(abs(&base, url.attribute("template")?))
}

#[derive(Deserialize)]
struct GetForm {
    library: String,
    url: String,
    #[serde(default)]
    title: String,
}

/// Download a free book from an OPDS catalog into kOpen.
async fn fetch_book(State(state): State<Lib>, Json(form): Json<GetForm>) -> Response {
    if accounts::current().is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if library(&form.library).filter(|l| l.kind == "opds").is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(url) = Url::parse(&form.url) else {
        return bad(StatusCode::BAD_REQUEST, "Bad link.");
    };
    let (kind, body, final_url) = match get_public(&url, MAX_BOOK).await {
        Ok(r) => r,
        Err(e) => return bad(StatusCode::BAD_GATEWAY, &e),
    };
    let ext = if kind.contains("epub") || body.starts_with(b"PK") && !kind.contains("cbz") && !kind.contains("comic") {
        "epub"
    } else if kind.contains("pdf") || body.starts_with(b"%PDF") {
        "pdf"
    } else if kind.contains("cbz") || kind.contains("comic") {
        "cbz"
    } else {
        return bad(StatusCode::BAD_REQUEST, "That is not a book file kOpen can keep.");
    };
    let stem: String = if form.title.trim().is_empty() {
        final_url.path_segments().and_then(|mut s| s.next_back()).unwrap_or("book").to_string()
    } else {
        form.title.trim().chars().take(100).collect()
    };
    let stem = stem.trim_end_matches(&format!(".{ext}")).to_string();
    let code = crate::drop::add_file(state, body, &format!("{stem}.{ext}")).await;
    accounts::events::audit("open-access download", &stem);
    Json(json!({ "status": code })).into_response()
}

#[derive(Deserialize)]
struct OdQuery {
    library: String,
    q: String,
}

/// Search an OverDrive library. With partner keys the results come from
/// OverDrive's catalog API; every result opens on the library's own site.
async fn overdrive(Query(q): Query<OdQuery>) -> Response {
    if accounts::current().is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    let Some(lib) = library(&q.library).filter(|l| l.kind == "overdrive") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let site = lib.url.trim_end_matches('/').to_string();
    let words = urlencode(q.q.trim());
    let link = format!("{site}/search?query={words}");
    match partner_search(&lib, q.q.trim()).await {
        Some(items) => Json(json!({ "link": link, "api": true, "items": items })).into_response(),
        None => Json(json!({ "link": link, "api": false, "items": [] })).into_response(),
    }
}

async fn partner_search(lib: &lending::Library, q: &str) -> Option<Vec<Value>> {
    let key = std::env::var("OVERDRIVE_CLIENT_KEY").ok()?;
    let secret = std::env::var("OVERDRIVE_CLIENT_SECRET").ok()?;
    let id = lib.overdrive_id.as_deref().filter(|s| !s.is_empty())?;
    let client = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().ok()?;
    let token: Value = client
        .post("https://oauth.overdrive.com/token")
        .basic_auth(key, Some(secret))
        .form(&[("grant_type", "client_credentials")])
        .send().await.ok()?.json().await.ok()?;
    let bearer = token["access_token"].as_str()?;
    let info: Value = client
        .get(format!("https://api.overdrive.com/v1/libraries/{}", urlencode(id)))
        .bearer_auth(bearer)
        .send().await.ok()?.json().await.ok()?;
    let products = info["links"]["products"]["href"].as_str()?;
    let found: Value = client
        .get(products)
        .query(&[("q", q), ("limit", "25")])
        .bearer_auth(bearer)
        .send().await.ok()?.json().await.ok()?;
    let site = lib.url.trim_end_matches('/');
    Some(
        found["products"].as_array()?.iter().map(|p| json!({
            "title": p["title"], "author": p["primaryCreator"]["name"],
            "cover": p["images"]["cover150Wide"]["href"],
            "link": format!("{site}/media/{}", p["crossRefId"].as_i64().map(|n| n.to_string()).unwrap_or_default()),
        })).collect(),
    )
}

// Internet Archive. Public-domain texts with an EPUB or PDF download come
// straight into kOpen; books it only lends open on archive.org.

#[derive(Deserialize)]
struct ArchiveQuery {
    library: String,
    q: String,
    #[serde(default)]
    page: u32,
}

fn archive_lib(id: &str) -> bool {
    library(id).is_some_and(|l| l.kind == "archive")
}

fn ia_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 100 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

async fn archive_search(Query(q): Query<ArchiveQuery>) -> Response {
    if accounts::current().is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !archive_lib(&q.library) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let words = q.q.trim();
    if words.is_empty() {
        return bad(StatusCode::BAD_REQUEST, "Search for something.");
    }
    let query = format!("({words}) AND mediatype:texts");
    let Ok(url) = Url::parse_with_params("https://archive.org/advancedsearch.php", &[
        ("q", query.as_str()), ("fl[]", "identifier"), ("fl[]", "title"), ("fl[]", "creator"),
        ("fl[]", "collection"), ("fl[]", "year"), ("rows", "30"), ("page", &(q.page.max(1)).to_string()),
        ("output", "json"), ("sort[]", "downloads desc"),
    ]) else {
        return bad(StatusCode::BAD_REQUEST, "Bad search.");
    };
    let (_, body, _) = match get_public(&url, MAX_FEED).await {
        Ok(r) => r,
        Err(e) => return bad(StatusCode::BAD_GATEWAY, &e),
    };
    let Ok(v) = serde_json::from_slice::<Value>(&body) else {
        return bad(StatusCode::BAD_GATEWAY, "The Archive sent something unreadable.");
    };
    let text = |x: &Value| match x {
        Value::Array(a) => a.iter().filter_map(|s| s.as_str()).collect::<Vec<_>>().join(", "),
        x => x.as_str().map(str::to_string).unwrap_or_else(|| x.to_string().trim_matches('"').to_string()),
    };
    let items: Vec<_> = v["response"]["docs"].as_array().into_iter().flatten().filter_map(|d| {
        let id = d["identifier"].as_str()?;
        let lent = match &d["collection"] {
            Value::Array(a) => a.iter().any(|c| matches!(c.as_str(), Some("inlibrary" | "printdisabled" | "lendinglibrary"))),
            c => matches!(c.as_str(), Some("inlibrary" | "printdisabled" | "lendinglibrary")),
        };
        Some(json!({
            "id": id, "title": text(&d["title"]), "author": text(&d["creator"]),
            "year": if d["year"].is_null() { String::new() } else { text(&d["year"]) },
            "cover": format!("https://archive.org/services/img/{id}"),
            "link": format!("https://archive.org/details/{id}"),
            "free": !lent,
        }))
    }).collect();
    Json(json!({ "items": items, "total": v["response"]["numFound"] })).into_response()
}

#[derive(Deserialize)]
struct ArchiveGet {
    library: String,
    id: String,
}

/// Download a free EPUB (or PDF) of an Archive item into kOpen.
async fn archive_get(State(state): State<Lib>, Json(form): Json<ArchiveGet>) -> Response {
    if accounts::current().is_none() {
        return StatusCode::UNAUTHORIZED.into_response();
    }
    if !archive_lib(&form.library) || !ia_id(&form.id) {
        return StatusCode::NOT_FOUND.into_response();
    }
    let Ok(meta_url) = Url::parse(&format!("https://archive.org/metadata/{}", form.id)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let meta: Value = match get_public(&meta_url, MAX_FEED).await {
        Ok((_, b, _)) => serde_json::from_slice(&b).unwrap_or_default(),
        Err(e) => return bad(StatusCode::BAD_GATEWAY, &e),
    };
    let files = meta["files"].as_array().cloned().unwrap_or_default();
    let restricted = |f: &Value| f["private"] == "true" || f["name"].as_str().is_some_and(|n| n.ends_with("_lcp.epub") || n.contains("_encrypted"));
    let pick = |ext: &str| files.iter().filter(|f| !restricted(f)).find_map(|f| f["name"].as_str().filter(|n| n.to_lowercase().ends_with(ext)).map(str::to_string));
    let Some(name) = pick(".epub").or_else(|| pick(".pdf")) else {
        return bad(StatusCode::BAD_REQUEST, "No free EPUB or PDF for this one. It may be lend-only: open it on archive.org.");
    };
    let Ok(url) = Url::parse(&format!("https://archive.org/download/{}/{}", form.id, urlencode(&name).replace("%2F", "/"))) else {
        return bad(StatusCode::BAD_REQUEST, "Bad file name.");
    };
    let (_, body, _) = match get_public(&url, MAX_BOOK).await {
        Ok(r) => r,
        Err(e) => return bad(StatusCode::BAD_GATEWAY, &e),
    };
    let title = meta["metadata"]["title"].as_str().unwrap_or(&form.id).chars().take(100).collect::<String>();
    let ext = if name.to_lowercase().ends_with(".pdf") { "pdf" } else { "epub" };
    let code = crate::drop::add_file(state, body, &format!("{title}.{ext}")).await;
    accounts::events::audit("archive.org download", &form.id);
    Json(json!({ "status": code })).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_atom_entries() {
        let base = Url::parse("https://example.org/opds/").unwrap();
        let xml = r#"<feed xmlns="http://www.w3.org/2005/Atom"><title>Free</title>
          <link rel="next" href="?page=2"/>
          <entry><title>Book</title><author><name>Ann</name></author>
            <link rel="http://opds-spec.org/acquisition/open-access" type="application/epub+zip" href="b.epub"/>
            <link rel="http://opds-spec.org/image/thumbnail" href="t.jpg"/></entry>
          <entry><title>Lent</title><link rel="http://opds-spec.org/acquisition/borrow" type="application/atom+xml" href="/borrow/1"/></entry>
          <entry><title>More</title><link rel="subsection" type="application/atom+xml;profile=opds-catalog" href="more"/></entry>
        </feed>"#;
        let f = parse_atom(xml, &base).unwrap();
        assert_eq!(f.next, "https://example.org/opds/?page=2");
        assert_eq!(f.entries[0].open, "https://example.org/opds/b.epub");
        assert_eq!(f.entries[0].author, "Ann");
        assert_eq!(f.entries[1].borrow, "https://example.org/borrow/1");
        assert_eq!(f.entries[2].nav, "https://example.org/opds/more");
    }

    #[test]
    fn blocks_private_addresses() {
        for ip in ["127.0.0.1", "10.0.0.1", "192.168.1.1", "169.254.1.1", "100.64.0.1", "::1", "fd00::1"] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
        assert!(public_ip("1.1.1.1".parse().unwrap()));
    }
}
