// Request limits per client address, so one client cannot hog the server or
// use it to hammer other sites. Kobo syncs, covers and book pages are left
// alone: a first sync pulls hundreds of them in a burst.

use std::{
    collections::HashMap,
    net::SocketAddr,
    sync::{Mutex, OnceLock},
    time::Instant,
};

use axum::{
    extract::{ConnectInfo, Request},
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
};

struct Bucket {
    tokens: f64,
    at: Instant,
}

/// (requests per minute, burst)
fn rule(method: &Method, path: &str) -> Option<(&'static str, f64, f64)> {
    let heavy = path.starts_with("/api/lending/opds")
        || path.starts_with("/api/lending/archive")
        || path.starts_with("/api/lending/overdrive")
        || path.starts_with("/api/openlibrary")
        || path.ends_with("/lookup")
        || path.ends_with("/cover") && method == Method::POST
        || path.starts_with("/api/search/text")
        || path.starts_with("/api/admin/backup")
        || path.starts_with("/api/me/export");
    if heavy {
        return Some(("heavy", 20.0, 10.0));
    }
    let sign_in = method == Method::POST
        && (path == "/login" || path == "/forgot" || path.starts_with("/reset/") || path.starts_with("/invite/") || path == "/setup");
    if sign_in {
        return Some(("signin", 10.0, 10.0));
    }
    let bulk = path.contains("/kobo/v1/")
        || path.contains("/covers/")
        || path.contains("/thumbnail/")
        || path.contains("/image/")
        || path.starts_with("/read/")
        || path.ends_with(".css")
        || path.ends_with(".js")
        || path.ends_with(".png")
        || path.ends_with(".svg");
    if bulk {
        return None;
    }
    Some(("general", 300.0, 120.0))
}

fn take(key: String, per_minute: f64, burst: f64) -> bool {
    static BUCKETS: OnceLock<Mutex<HashMap<String, Bucket>>> = OnceLock::new();
    let mut map = BUCKETS.get_or_init(Default::default).lock().unwrap_or_else(|p| p.into_inner());
    let now = Instant::now();
    if map.len() > 50_000 {
        map.retain(|_, b| now.duration_since(b.at).as_secs() < 600);
    }
    let b = map.entry(key).or_insert(Bucket { tokens: burst, at: now });
    b.tokens = (b.tokens + now.duration_since(b.at).as_secs_f64() * per_minute / 60.0).min(burst);
    b.at = now;
    if b.tokens >= 1.0 {
        b.tokens -= 1.0;
        true
    } else {
        false
    }
}

pub async fn limit(request: Request, next: Next) -> Response {
    if std::env::var("RATE_LIMIT").as_deref() == Ok("off") {
        return next.run(request).await;
    }
    if let Some((name, per_minute, burst)) = rule(request.method(), request.uri().path()) {
        let peer = request.extensions().get::<ConnectInfo<SocketAddr>>().map(|c| c.0);
        let ip = super::session::client_ip(request.headers(), peer);
        if !take(format!("{name}:{ip}"), per_minute, burst) {
            let mut r = (StatusCode::TOO_MANY_REQUESTS, "Slow down a little and try again.").into_response();
            r.headers_mut().insert("retry-after", axum::http::HeaderValue::from_static("30"));
            return r;
        }
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_runs_out() {
        let key = "test:1".to_string();
        let ok = (0..12).filter(|_| take(key.clone(), 1.0, 10.0)).count();
        assert_eq!(ok, 10);
        assert!(rule(&Method::GET, "/kobo/v1/library/sync").is_none());
    }
}
