//! Identity assertions: the JWKS that upstreams verify them with, and
//! rotating the operator signing key.

use axum::extract::State;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};

use super::operator_api::{OpError, OpResult, Operator};
use super::HostedState;

/// `GET /.well-known/jwks.json` on every host.
pub fn public_router() -> Router<HostedState> {
    Router::new().route("/.well-known/jwks.json", get(jwks))
}

/// Under `/operator/v1`.
pub fn operator_router() -> Router<HostedState> {
    Router::new().route("/signing-keys/rotate", post(rotate))
}

async fn jwks(State(s): State<HostedState>) -> Response {
    match s.signer.jwks().await {
        Ok(set) => ([(header::CACHE_CONTROL, "public, max-age=300")], Json(set)).into_response(),
        Err(e) => {
            tracing::error!(error = %e, "could not serve the JWKS");
            super::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal",
                "internal error; see server logs",
            )
        }
    }
}

async fn rotate(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    op.need("signing-keys:write")?;
    let kid = s.signer.rotate().await.map_err(OpError::Internal)?;
    tracing::info!(%kid, by = %op.name, "identity signing key rotated");
    Ok(Json(json!({ "kid": kid })))
}
