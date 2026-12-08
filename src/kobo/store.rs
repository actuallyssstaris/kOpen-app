// Talks to the real Kobo store for anything that isn't one of our books.
// Off with KOBO_STORE=off.

use std::sync::OnceLock;

use axum::{
    body::{Body, Bytes},
    extract::OriginalUri,
    http::{header, HeaderMap, HeaderName, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use tracing::warn;

const STORE: &str = "https://storeapi.kobo.com/v1";
pub const COVERS: &str = "https://cdn.kobo.com/book-images";

pub fn enabled() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();

    *ON.get_or_init(|| {
        !matches!(
            std::env::var("KOBO_STORE").unwrap_or_default().trim(),
            "off" | "0" | "false" | "no"
        )
    })
}

fn client() -> &'static reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();

    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(60))
            .build()
            .expect("http client")
    })
}

// Headers that belong to one hop and must not be copied.
fn skip(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "host" | "connection" | "content-length" | "transfer-encoding" | "keep-alive" | "upgrade"
    )
}

pub async fn send(
    method: Method,
    path: &str,
    headers: &HeaderMap,
    body: Bytes,
) -> Option<reqwest::Response> {
    let mut request = client().request(method, format!("{STORE}{path}"));

    for (name, value) in headers {
        if !skip(name) {
            request = request.header(name, value);
        }
    }

    match request.body(body).send().await {
        Ok(response) => Some(response),
        Err(error) => {
            warn!("kobo store unreachable: {error}");
            None
        }
    }
}

pub async fn into_response(response: reqwest::Response) -> Response {
    let status = response.status();
    let mut headers = HeaderMap::new();

    for (name, value) in response.headers() {
        if !skip(name) {
            headers.append(name, value.clone());
        }
    }

    let body = response.bytes().await.unwrap_or_default();
    (status, headers, Body::from(body)).into_response()
}

// Forward the request as-is. Used for every route we don't answer ourselves.
pub async fn forward(
    method: Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !enabled() {
        return StatusCode::NOT_FOUND.into_response();
    }

    match send(method, &store_path(&uri), &headers, body).await {
        Some(response) => into_response(response).await,
        None => StatusCode::BAD_GATEWAY.into_response(),
    }
}

// "/<key>/kobo/v1/user/profile?x=1" -> "/user/profile?x=1"
pub fn store_path(uri: &Uri) -> String {
    let full = uri.path_and_query().map(|p| p.as_str()).unwrap_or("/");

    match full.find("/kobo/v1") {
        Some(at) => full[at + "/kobo/v1".len()..].to_string(),
        None => full.to_string(),
    }
}

pub fn without_gzip(headers: &HeaderMap) -> HeaderMap {
    let mut headers = headers.clone();
    headers.remove(header::ACCEPT_ENCODING);
    headers
}
