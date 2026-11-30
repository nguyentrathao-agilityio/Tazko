use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::map_response;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use serde_json::json;

use crate::state::AppState;
use crate::web::{self, Asset};

const RESERVED: [&str; 3] = ["/api/", "/auth/", "/ws"];
const PAGE_POLICY: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: blob:; connect-src 'self'; frame-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'; object-src 'none'";
const HSTS: &str = "max-age=31536000";

pub fn router(state: AppState) -> Router {
    let https = state.settings.public_url.starts_with("https://");
    Router::new()
        .route("/health", get(health))
        .merge(crate::api::routes())
        .merge(crate::auth::routes())
        .merge(crate::admin::routes())
        .merge(crate::company::routes())
        .merge(crate::projects::routes())
        .merge(crate::boards::routes())
        .merge(crate::cards::routes())
        .merge(crate::search::routes())
        .merge(crate::undo::routes())
        .merge(crate::inbound::routes())
        .merge(crate::integrations::git::routes())
        .merge(crate::integrations::git_events::routes())
        .merge(crate::settings::routes())
        .merge(crate::realtime::routes())
        .merge(crate::files::routes())
        .merge(crate::notifications::routes())
        .merge(crate::templates::routes())
        .merge(crate::import::routes())
        .merge(crate::mycards::routes())
        .merge(crate::webhooks::routes())
        .merge(crate::mail::routes())
        .merge(crate::device::routes())
        .merge(crate::notifications::email::routes())
        .fallback(static_file)
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::auth::require_csrf,
        ))
        .layer(map_response(move |res| security_headers(res, https)))
        .with_state(state)
}

async fn security_headers(mut res: Response, https: bool) -> Response {
    let headers = res.headers_mut();
    let page = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|t| t.starts_with("text/html"));
    let mut add = |name: header::HeaderName, value: &'static str| {
        headers
            .entry(name)
            .or_insert(HeaderValue::from_static(value));
    };
    add(header::X_CONTENT_TYPE_OPTIONS, "nosniff");
    add(header::REFERRER_POLICY, "same-origin");
    add(header::X_FRAME_OPTIONS, "DENY");
    if page {
        add(header::CONTENT_SECURITY_POLICY, PAGE_POLICY);
    }

    if https {
        add(header::STRICT_TRANSPORT_SECURITY, HSTS);
    }

    res
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "sqlite": rusqlite::version(),
    }))
}

async fn static_file(method: Method, uri: Uri, headers: HeaderMap) -> Response {
    if method != Method::GET && method != Method::HEAD {
        return StatusCode::METHOD_NOT_ALLOWED.into_response();
    }

    let path = uri.path();
    if RESERVED.iter().any(|p| path.starts_with(p)) {
        return (StatusCode::NOT_FOUND, Json(json!({ "error": "not found" }))).into_response();
    }

    let lookup = if path == "/" { "/index.html" } else { path };
    match web::find(lookup) {
        Some(asset) => serve(asset, &headers, cache_for(lookup)),
        None if path.starts_with("/assets/") || has_extension(path) => {
            StatusCode::NOT_FOUND.into_response()
        }
        None => serve(web::index(), &headers, "no-cache"),
    }
}

fn cache_for(path: &str) -> &'static str {
    if path.starts_with("/assets/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

fn has_extension(path: &str) -> bool {
    path.rsplit('/')
        .next()
        .is_some_and(|name| name.contains('.'))
}

fn accepts_brotli(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|enc| {
            let mut parts = enc.trim().split(';');
            let name = parts.next().unwrap_or("").trim();
            let refused = parts.any(|q| matches!(q.trim(), "q=0" | "q=0.0" | "q=0.00" | "q=0.000"));
            name.eq_ignore_ascii_case("br") && !refused
        })
}

fn serve(asset: &'static Asset, headers: &HeaderMap, cache: &'static str) -> Response {
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, asset.mime)
        .header(header::CACHE_CONTROL, cache)
        .header(header::VARY, HeaderValue::from_static("accept-encoding"))
        .header("x-content-type-options", "nosniff");

    let body = if accepts_brotli(headers) {
        builder = builder.header(header::CONTENT_ENCODING, "br");
        Body::from(asset.br)
    } else {
        Body::from(web::decompress(asset))
    };
    builder.body(body).expect("static response")
}
