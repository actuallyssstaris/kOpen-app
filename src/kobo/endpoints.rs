use std::sync::{Arc, Mutex, OnceLock};

use crate::{
    auth::public_base,
    library::models::LibraryState,
};

use super::{
    library::create_library_router,
    models::{AuthDeviceRequest, AuthDeviceResponse},
    shelf, store,
};

use axum::{
    body::Bytes,
    http::{header, HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::{any, get, post},
    Json, Router,
};
use serde_json::Value;
use tracing::info;

const INITIALIZATION_DATA: &str = include_str!("./data/initialization.json");

pub fn create_kobo_router() -> Router<Arc<Mutex<LibraryState>>> {
    if store::enabled() {
        info!("kobo store: on, unknown requests go to storeapi.kobo.com");

        return Router::new()
            .route("/initialization", get(handle_store_initialization))
            .route("/products", any(shelf::products))
            .route("/products/{*rest}", any(shelf::products))
            .route("/user/recommendations", get(shelf::empty_page))
            .route("/user/wishlist", get(shelf::empty_page))
            .route("/user/reviews", get(shelf::user_reviews))
            .nest("/library", create_library_router())
            .fallback(store::forward);
    }

    Router::new()
        .route("/auth/device", post(handle_auth_device))
        .route("/user/profile", get(stub))
        .route("/user/loyalty/benefits", get(stub))
        .route("/user/recommendations", get(stub))
        .route("/deals", get(stub))
        .route("/products/{*_}", get(stub))
        .route("/analytics/{*_}", get(stub).post(stub))
        .route("/affiliate", get(stub))
        .route("/initialization", get(handle_initialization))
        .route("/user/wishlist", get(stub))
        .nest("/library", create_library_router())
}

async fn handle_auth_device(Json(_): Json<AuthDeviceRequest>) -> impl IntoResponse {
    (
        StatusCode::OK,
        Json(AuthDeviceResponse::sample()),
    )
}

async fn handle_initialization() -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    headers.insert("x-kobo-apitoken", HeaderValue::from_static("e30="));

    (headers, initialization()).into_response()
}

// Kobo's own resource list, with sync and covers pointed back at us.
async fn handle_store_initialization(headers: HeaderMap) -> Response {
    let reply = store::send(
        Method::GET,
        "/initialization",
        &store::without_gzip(&headers),
        Bytes::new(),
    )
    .await;

    let Some(reply) = reply.filter(|reply| reply.status().is_success()) else {
        return handle_initialization().await;
    };

    let token = reply.headers().get("x-kobo-apitoken").cloned();
    let Ok(mut root) = reply.json::<Value>().await else {
        return handle_initialization().await;
    };

    patch(&mut root);

    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json; charset=utf-8"),
    );
    if let Some(token) = token {
        headers.insert("x-kobo-apitoken", token);
    }

    (headers, root.to_string()).into_response()
}

// Built once with a placeholder; each user gets their own token in the URLs.
fn initialization() -> String {
    static INITIALIZED: OnceLock<String> = OnceLock::new();

    INITIALIZED
        .get_or_init(|| {
            let mut root: Value =
                serde_json::from_str(INITIALIZATION_DATA).unwrap_or(Value::Null);
            patch_with(&mut root, TOKEN_SLOT);
            root.to_string()
        })
        .replace(TOKEN_SLOT, &crate::accounts::token())
}

const TOKEN_SLOT: &str = "__kopen_token__";

fn patch(root: &mut Value) {
    patch_with(root, &crate::accounts::token());
}

fn patch_with(root: &mut Value, key: &str) {
    let base = public_base();

    if let Some(resources) = root.get_mut("Resources").and_then(Value::as_object_mut) {
        resources.insert("image_host".to_string(), Value::String(base.to_string()));
        resources.insert(
            "image_url_template".to_string(),
            Value::String(format!(
                "{base}/{key}/covers/{{ImageId}}/{{width}}/{{height}}/false/image.jpg"
            )),
        );
        resources.insert(
            "image_url_quality_template".to_string(),
            Value::String(format!(
                "{base}/{key}/covers/{{ImageId}}/{{width}}/{{height}}/{{Quality}}/{{isGreyscale}}/image.jpg"
            )),
        );
        resources.insert(
            "library_sync".to_string(),
            Value::String(format!("{base}/{key}/kobo/v1/library/sync")),
        );
    }
}

async fn stub() -> (StatusCode, &'static str) {
    (StatusCode::OK, "{}")
}
