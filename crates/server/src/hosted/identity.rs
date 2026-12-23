//! Identity assertions: the JWKS that upstreams verify them with,
//! rotating the operator signing key, and the portal's guidance for
//! admins whose upstreams verify them (settings and a sample).

use std::collections::BTreeMap;

use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use forge_core::{AssertionClaims, AuthConfig, AuthKind, ToolDef, ValidationErrors};
use forge_store::StoreError;
use serde_json::{json, Value};

use super::operator_api::{OpError, OpResult, Operator};
use super::portal_api::{Portal, PortalResult};
use super::HostedState;

/// `GET /.well-known/jwks.json` on every host.
pub fn public_router() -> Router<HostedState> {
    Router::new().route("/.well-known/jwks.json", get(jwks))
}

/// Under `/operator/v1`.
pub fn operator_router() -> Router<HostedState> {
    Router::new().route("/signing-keys/rotate", post(rotate))
}

/// Under the portal API (admins only).
pub fn portal_router() -> Router<HostedState> {
    let mut r = Router::new();
    for prefix in ["", "/t/{tenant}"] {
        let p = format!("{prefix}/portal/api/projects/{{project}}");
        r = r.route(&format!("{p}/verify"), get(verify)).route(
            &format!("{p}/tools/{{tool}}/sample-assertion"),
            post(sample),
        );
    }
    r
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

// ---- portal guidance -----------------------------------------------------------

/// The claims an assertion carries, for upstream developers.
const CLAIMS: [(&str, &str); 13] = [
    ("sub", "the person's permanent id: user|<user id> for a user, with a key or signed in, local|<tenant id>:<member id> for an admin with a password, the provider's own id for someone from your identity provider, embed|<subject> for someone sent by your app's one-time link"),
    ("iss", "who issued it: this server's address"),
    ("aud", "who it is for: the audience set for your API"),
    ("iat", "issued at (seconds since the epoch)"),
    ("exp", "expires at (seconds since the epoch)"),
    ("jti", "a unique id, to refuse replays"),
    ("tenant", "the workspace's slug"),
    ("tenant_id", "the workspace's id"),
    ("project", "the project's slug"),
    ("tool", "the tool's name"),
    ("email", "the person's email, only when it is known"),
    ("login", "the username (users only, with a key or signed in)"),
    ("sample", "present, and true, only on test assertions made from the portal; refuse any assertion that carries it in production"),
];

/// The claims an assertion carries, as `[{name, description}]`.
pub(crate) fn claims_json() -> Vec<Value> {
    CLAIMS
        .iter()
        .map(|(name, about)| json!({ "name": name, "description": about }))
        .collect()
}

/// A tool's identity-assertion settings: (header, audience, lifetime).
fn assertion_of(t: &ToolDef, auths: &[AuthConfig]) -> Option<(String, String, u32)> {
    let id = t.kind.auth_ref()?;
    match &auths.iter().find(|a| a.id == id)?.kind {
        AuthKind::IdentityAssertion {
            header,
            audience,
            ttl_secs,
        } => Some((
            header.clone(),
            audience.clone(),
            // As the signer applies it.
            (*ttl_secs).clamp(
                forge_hosted::identity::MIN_TTL_SECS,
                forge_hosted::identity::MAX_TTL_SECS,
            ),
        )),
        _ => None,
    }
}

/// Per tool of the project that sends an identity assertion: what its
/// upstream needs to verify it.
async fn verify(
    State(s): State<HostedState>,
    p: Portal,
    Path(params): Path<BTreeMap<String, String>>,
) -> PortalResult<Json<Value>> {
    p.admin()?;
    let pr = p
        .project(&s, params.get("project").map_or("", String::as_str))
        .await?;
    let ts = p.store(&s);
    let auths = ts.list_auth_configs(pr.id).await?;
    let issuer = s.signer.issuer();
    let jwks_url = format!("{issuer}/.well-known/jwks.json");
    let claims = claims_json();
    let out: Vec<Value> = ts
        .list_tools(pr.id)
        .await?
        .iter()
        .filter_map(|t| {
            let (header, audience, ttl_secs) = assertion_of(t, &auths)?;
            Some(json!({
                "tool": t.name,
                "enabled": t.enabled,
                "jwks_url": jwks_url,
                "issuer": issuer,
                "audience": audience,
                "header": header,
                "ttl_secs": ttl_secs,
                "claims": claims,
            }))
        })
        .collect();
    Ok(Json(json!(out)))
}

/// A real assertion for the calling admin, with the tool's audience and
/// lifetime, marked `sample: true`: the token, its JOSE header and claims,
/// and the HTTP header the tool sends it in.
async fn sample(
    State(s): State<HostedState>,
    p: Portal,
    Path(params): Path<BTreeMap<String, String>>,
) -> PortalResult<Json<Value>> {
    p.write()?;
    p.admin()?;
    let pr = p
        .project(&s, params.get("project").map_or("", String::as_str))
        .await?;
    let name = params.get("tool").map_or("", String::as_str);
    let ts = p.store(&s);
    let tool = ts
        .list_tools(pr.id)
        .await?
        .into_iter()
        .find(|t| t.name == name)
        .ok_or(StoreError::NotFound("tool"))?;
    let auths = ts.list_auth_configs(pr.id).await?;
    let Some((header, audience, ttl_secs)) = assertion_of(&tool, &auths) else {
        return Err(ValidationErrors::single("tool", "doesn't send an identity assertion").into());
    };
    if !tool.enabled {
        return Err(StoreError::Conflict(
            "the tool is turned off; turn it on before making a sample assertion".into(),
        )
        .into());
    }
    let person = super::mcp::person_for_member(
        &s,
        &p.site.tenant,
        &pr.slug,
        &p.who.member,
        p.who.identity.clone(),
    )
    .await?;
    let claims = AssertionClaims {
        audience,
        ttl_secs,
        login: person.login().map(str::to_owned),
        subject: person.subject,
        email: person.email,
        tenant: person.tenant,
        tenant_id: person.tenant_id,
        project: person.project,
        tool: tool.name,
    };
    let (token, jose, signed) = s.signer.sample(&claims).await.map_err(OpError::Internal)?;
    Ok(Json(json!({
        "header": jose,
        "claims": signed,
        "http_header": header,
        "token": token,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sub_says_what_each_kind_of_person_gets() {
        let (_, about) = CLAIMS.iter().find(|(n, _)| *n == "sub").unwrap();
        for form in [
            "user|<user id>",
            "local|<tenant id>:<member id>",
            "embed|<subject>",
            "identity provider",
        ] {
            assert!(about.contains(form), "{form}");
        }
        // The pages show descriptions as plain text.
        assert!(CLAIMS.iter().all(|(_, d)| !d.contains('`')));
    }
}
