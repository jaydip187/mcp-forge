//! `POST …/client-errors`: a dashboard page that crashed in the browser
//! says where, and gets the reference it shows. Only shapes that can't carry
//! a customer's data are accepted.

use std::sync::LazyLock;
use std::time::Duration;

use axum::extract::rejection::JsonRejection;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::header::RETRY_AFTER;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Extension, Json, Router};
use forge_mcp::fault::current_ref;
use serde::Deserialize;
use serde_json::json;

use crate::hosted::limits::WindowLimit;
use crate::hosted::operator_api::{OpError, Operator};
use crate::hosted::portal_api::Portal;
use crate::hosted::HostedState;
use crate::login::CurrentUser;
use crate::security::error;
use crate::AppState;

const MAX_BYTES: usize = 8 * 1024;
const PER_MINUTE: u32 = 10;

static LIMIT: LazyLock<WindowLimit<String>> =
    LazyLock::new(|| WindowLimit::new(PER_MINUTE, Duration::from_secs(60)));

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Report {
    route: String,
    version: String,
    error_type: String,
    positions: Vec<String>,
}

impl Report {
    /// The dashboard sends route patterns, names and file positions only;
    /// anything else isn't from it.
    fn is_plain(&self) -> bool {
        let plain = |s: &str, max: usize, extra: &str| {
            s.len() <= max
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
        };
        self.route.starts_with('/')
            && plain(&self.route, 200, "/:-")
            && plain(&self.version, 40, ".-+")
            && plain(&self.error_type, 40, "")
            && self.positions.len() <= 10
            && self.positions.iter().all(|p| plain(p, 120, "._-:"))
    }
}

type Body = Result<Json<Report>, JsonRejection>;

/// Self-hosted, under `/api`.
pub fn router() -> Router<AppState> {
    Router::new()
        .route("/client-errors", post(self_hosted))
        .layer(DefaultBodyLimit::max(MAX_BYTES))
}

/// Hosted: the portal, and the operator dashboard when it is served.
pub fn hosted_router(console: bool) -> Router<HostedState> {
    let mut r = Router::new()
        .route("/portal/api/client-errors", post(portal))
        .route("/t/{tenant}/portal/api/client-errors", post(portal));
    if console {
        r = r.route("/operator/v1/client-errors", post(operator));
    }
    r.layer(DefaultBodyLimit::max(MAX_BYTES))
}

async fn self_hosted(
    State(_): State<AppState>,
    user: Option<Extension<CurrentUser>>,
    body: Body,
) -> Response {
    // Without accounts (sign-in off) everyone shares one count.
    let who = user.map_or_else(
        || "self".to_owned(),
        |Extension(u)| format!("user:{}", u.user.id),
    );
    record(who, "self-hosted", body)
}

async fn operator(op: Operator, body: Body) -> Result<Response, OpError> {
    Ok(record(op.creator(), "operator", body))
}

async fn portal(p: Portal, body: Body) -> Response {
    if let Err(e) = p.write() {
        return e.into_response();
    }
    let who = format!("{}:{}", p.actor(), p.site.tenant.id.0);
    record(who, "portal", body)
}

fn record(who: String, app: &str, body: Body) -> Response {
    if let Err(wait) = LIMIT.take(who) {
        let mut r = error(
            StatusCode::TOO_MANY_REQUESTS,
            "rate_limited",
            "too many crash reports; try again in a minute",
        );
        r.headers_mut()
            .insert(RETRY_AFTER, (wait.as_secs() + 1).into());
        return r;
    }
    let report = match body {
        Ok(Json(r)) if r.is_plain() => r,
        Ok(_) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "validation",
                "not a dashboard crash report",
            )
        }
        // The reason could repeat what was sent.
        Err(e) => return error(e.status(), "bad_request", "not a dashboard crash report"),
    };
    tracing::error!(
        app,
        route = report.route,
        ui_version = report.version,
        error_type = report.error_type,
        positions = report.positions.join(" "),
        "a dashboard page crashed in the browser"
    );
    let reference = current_ref().map(|r| r.to_string());
    Json(json!({ "reference": reference })).into_response()
}
