// The store tab, answered from our own library.
// Lists, search, book pages and prices only ever show our books.

use std::sync::{Arc, Mutex};

use axum::{
    body::Bytes,
    extract::{OriginalUri, State},
    http::{Method, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::library::models::{book_id, Book, LibraryState};

use super::{reviews, store};

const LIST_NAME: &str = "My books";

fn list_id() -> Uuid {
    book_id("kopen|shelf")
}

fn books(library: &Arc<Mutex<LibraryState>>) -> Arc<Vec<Book>> {
    let library = library.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    crate::library::owners::filter(&library.books)
}

fn product(book: &Book) -> Value {
    let id = book.id;
    let mut product = json!({
        "Id": id,
        "CrossRevisionId": id,
        "WorkId": id,
        "ImageId": id,
        "Title": book.title,
        "Subtitle": "",
        "Contributors": book.author,
        "ContributorRoles": [{ "Name": book.author, "Role": "Author" }],
        "Description": book.description,
        "Language": "en",
        "PublisherName": "kOpen",
        "PublicationDate": "2000-01-01T00:00:00.0000000Z",
        "Slug": format!("kopen-{id}"),
        "ExternalIds": [],
        "IsFree": true,
        "Price": { "Currency": "USD", "Price": 0 },
        "HasPreview": false,
        "IsPreOrder": false,
        "IsInternetArchive": false,
        "IsRecommendation": false,
        "IsContentSharingEnabled": false,
        "AgeVerificationRequired": false,
        "EligibleForKoboLoveDiscount": false,
        "Rating": 0,
        "TotalRating": 0,
    });

    if let Some(rating) = reviews::get(&id.to_string()).and_then(|r| r.rating) {
        product["Rating"] = json!(rating as f64);
        product["TotalRating"] = json!(1);
    }

    if let Some(series) = &book.series {
        let series_id = book_id(&format!("series|{}", series.name));
        product["SeriesName"] = json!(series.name);
        product["SeriesId"] = json!(series_id);
        product["SeriesNumber"] = json!(series.number.to_string());
        product["SeriesNumberFloat"] = json!(series.number);
        product["SeriesSlug"] = json!(format!("kopen-{series_id}"));
    }

    product
}

fn page(items: Vec<Value>, query: &str) -> Value {
    let size = param(query, "page_size")
        .and_then(|v| v.parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(100);
    let index = param(query, "page_index")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);

    let total = items.len();
    let pages = total.div_ceil(size).max(1);
    let items: Vec<Value> = items.into_iter().skip(index * size).take(size).collect();

    json!({
        "Items": items,
        "ItemCount": items.len(),
        "TotalPageCount": pages,
        "TotalItemCount": total,
        "CurrentPageIndex": index,
        "ItemsPerPage": size,
        "VersionCode": 2,
    })
}

fn wrapped<'a>(books: impl Iterator<Item = &'a Book>) -> Vec<Value> {
    books.map(|book| json!({ "Book": product(book) })).collect()
}

fn param(query: &str, name: &str) -> Option<String> {
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        key.eq_ignore_ascii_case(name).then(|| decode(value))
    })
}

fn decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;

    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                match u8::from_str_radix(&value[i + 1..i + 3], 16) {
                    Ok(byte) => {
                        out.push(byte);
                        i += 2;
                    }
                    Err(_) => out.push(b'%'),
                }
            }
            byte => out.push(byte),
        }
        i += 1;
    }

    String::from_utf8_lossy(&out).into_owned()
}

fn matches(book: &Book, query: &str) -> bool {
    let haystack = format!("{} {}", book.title, book.author).to_lowercase();
    query
        .to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .all(|word| haystack.contains(word))
}

fn find(books: &[Book], id: &str) -> Option<Book> {
    let id = id.parse::<Uuid>().ok()?;
    books.iter().find(|book| book.id == id).cloned()
}

// Everything under /products.
pub async fn products(
    State(library): State<Arc<Mutex<LibraryState>>>,
    method: Method,
    OriginalUri(uri): OriginalUri,
    body: Bytes,
) -> Response {
    let full = store::store_path(&uri);
    let (path, query) = full.split_once('?').unwrap_or((&full, ""));
    let rest = path.trim_start_matches("/products").trim_matches('/');
    let parts: Vec<&str> = rest.split('/').collect();

    if method != Method::GET {
        match parts.as_slice() {
            [id, "rating", n] => reviews::rate(id, n.parse().unwrap_or(0)),
            [id, "reviews"] => reviews::save(id, &body),
            _ => {}
        }
        return StatusCode::OK.into_response();
    }
    let books = books(&library);

    let body = match parts.as_slice() {
        [""] => {
            let q = param(query, "q").unwrap_or_default();
            page(wrapped(books.iter().filter(|b| matches(b, &q))), query)
        }
        ["featured"] => {
            let lists = vec![json!({
                "Id": list_id(),
                "Name": LIST_NAME,
                "ProductTypes": ["Book"],
            })];
            page(lists, query)
        }
        ["featured", _] => page(wrapped(books.iter()), query),
        ["dailydeal"] => json!({}),
        ["books", "subscriptions"] => json!({ "Items": [] }),
        ["books", "series", id] => {
            let series = books.iter().filter(|b| {
                b.series
                    .as_ref()
                    .is_some_and(|s| book_id(&format!("series|{}", s.name)).to_string() == *id)
            });
            page(wrapped(series), query)
        }
        ["books", id] => match find(&books, id) {
            Some(book) => product(&book),
            None => return StatusCode::NOT_FOUND.into_response(),
        },
        [ids, "prices"] => {
            let items: Vec<Value> = ids
                .split(',')
                .filter_map(|id| find(&books, id))
                .map(|book| {
                    json!({
                        "Id": book.id,
                        "CrossRevisionId": book.id,
                        "Price": { "Currency": "USD", "Price": 0 },
                        "EligibleForKoboLoveDiscount": false,
                        "IsPreOrder": false,
                    })
                })
                .collect();
            json!({ "Items": items })
        }
        [id, "nextread"] => json!({ *id: [] }),
        [id, "reviews"] => reviews::for_book(id),
        [_, _] => page(Vec::new(), query),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };

    Json(body).into_response()
}

// GET /user/reviews?ProductIds=a,b
pub async fn user_reviews(OriginalUri(uri): OriginalUri) -> Response {
    let full = store::store_path(&uri);
    let query = full.split_once('?').map(|(_, q)| q).unwrap_or("");
    let ids = param(query, "ProductIds").unwrap_or_default();
    let ids: Vec<&str> = ids.split(',').filter(|id| !id.is_empty()).collect();
    Json(reviews::mine(&ids)).into_response()
}

// Store side lists that would show Kobo's catalog.
pub async fn empty_page(OriginalUri(uri): OriginalUri) -> Response {
    let full = store::store_path(&uri);
    let query = full.split_once('?').map(|(_, q)| q).unwrap_or("");
    Json(page(Vec::new(), query)).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_queries() {
        assert_eq!(decode("Shelter%20the+Sea"), "Shelter the Sea");
        assert_eq!(param("a=1&q=kopen%20test", "q").as_deref(), Some("kopen test"));
    }

    #[test]
    fn pages() {
        let items = (0..5).map(|i| json!(i)).collect();
        let out = page(items, "page_index=1&page_size=2");
        assert_eq!(out["Items"], json!([2, 3]));
        assert_eq!(out["TotalPageCount"], 3);
    }
}
