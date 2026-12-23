//! The font and picture of the sign-in pages. Built in, so the pages look
//! right with the web UI off, on every host.

use axum::extract::Path;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, X_CONTENT_TYPE_OPTIONS};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

const FONT: &[u8] = include_bytes!("../../assets/auth/inter.woff2");
const PICTURE: &[u8] = include_bytes!("../../assets/auth/stack.png");

pub fn router<S: Clone + Send + Sync + 'static>() -> Router<S> {
    Router::new().route("/auth/static/{file}", get(file))
}

async fn file(Path(name): Path<String>) -> Response {
    let (mime, bytes) = match name.as_str() {
        "inter.woff2" => ("font/woff2", FONT),
        "stack.png" => ("image/png", PICTURE),
        _ => {
            return super::error(StatusCode::NOT_FOUND, "not_found", "no such file");
        }
    };
    (
        [
            (CONTENT_TYPE, mime),
            (CACHE_CONTROL, "public, max-age=86400"),
            (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}
