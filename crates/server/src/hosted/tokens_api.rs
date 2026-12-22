//! Operator tokens: the credentials programs send to `/operator/v1`. A
//! token is shown once, when it is made or regenerated; nobody can hand out
//! scopes they don't hold themselves.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use forge_core::ValidationErrors;
use forge_store::{OperatorToken, OPERATOR_SCOPES};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use super::operator_api::{OpResult, Operator};
use super::HostedState;

pub fn router() -> Router<HostedState> {
    Router::new()
        .route("/tokens", get(list_tokens).post(create_token))
        .route("/tokens/{id}", delete(delete_token))
        .route("/tokens/{id}/regenerate", post(regenerate_token))
}

#[derive(Deserialize)]
struct TokenBody {
    name: String,
    scopes: Vec<String>,
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
}

#[derive(Deserialize, Default)]
struct RegenerateBody {
    /// The new expiry; left out, the token keeps the one it has.
    #[serde(default)]
    expires_at: Option<DateTime<Utc>>,
}

/// The answer that carries the token itself, the only time it is shown.
fn shown_once(t: &OperatorToken, token: &str) -> Value {
    let mut v = json!(t);
    v["token"] = json!(token);
    v
}

fn may_grant(op: &Operator, scopes: &[String]) -> OpResult<()> {
    for sc in scopes {
        if let Some(scope) = OPERATOR_SCOPES.iter().find(|x| *x == sc) {
            op.need(scope)?;
        }
    }
    Ok(())
}

fn check_expiry(expires_at: Option<DateTime<Utc>>, message: &str) -> OpResult<()> {
    match expires_at {
        Some(e) if e <= Utc::now() => Err(ValidationErrors::single("expires_at", message).into()),
        _ => Ok(()),
    }
}

async fn list_tokens(op: Operator, State(s): State<HostedState>) -> OpResult<Json<Value>> {
    op.need("tokens:write")?;
    Ok(Json(json!(
        s.store.operator().list_operator_tokens().await?
    )))
}

async fn create_token(
    op: Operator,
    State(s): State<HostedState>,
    Json(b): Json<TokenBody>,
) -> OpResult<(StatusCode, Json<Value>)> {
    op.need("tokens:write")?;
    may_grant(&op, &b.scopes)?;
    check_expiry(b.expires_at, "must be in the future")?;
    let scopes: Vec<&str> = b.scopes.iter().map(String::as_str).collect();
    let (t, token) = s
        .store
        .operator()
        .create_operator_token(&b.name, &scopes, b.expires_at)
        .await?;
    Ok((StatusCode::CREATED, Json(shown_once(&t, &token))))
}

/// Replaces the token; the old one stops working at once.
async fn regenerate_token(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
    body: Option<Json<RegenerateBody>>,
) -> OpResult<Json<Value>> {
    op.need("tokens:write")?;
    let new_expiry = body.and_then(|Json(b)| b.expires_at);
    let store = s.store.operator();
    let old = store.get_operator_token(id).await?;
    may_grant(&op, &old.scopes)?;
    check_expiry(new_expiry, "must be in the future")?;
    let expires_at = new_expiry.or(old.expires_at);
    check_expiry(expires_at, "this token has expired: choose a new expiry")?;
    let (t, token) = store
        .regenerate_operator_token(id, &old.scopes, expires_at)
        .await?;
    Ok(Json(shown_once(&t, &token)))
}

async fn delete_token(
    op: Operator,
    State(s): State<HostedState>,
    Path(id): Path<Uuid>,
) -> OpResult<StatusCode> {
    op.need("tokens:write")?;
    s.store.operator().delete_operator_token(id).await?;
    Ok(StatusCode::NO_CONTENT)
}
