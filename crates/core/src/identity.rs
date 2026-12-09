//! Signed identity assertions: a short-lived JWT naming the person behind a
//! tool call, sent upstream (hosted mode). The signer lives in the hosted
//! crate; tools only see this trait.

use std::future::Future;
use std::pin::Pin;

/// What an assertion says. `subject` is the person's identity at the
/// operator's identity provider, or `user|{id}` for a tenant user's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssertionClaims {
    pub audience: String,
    pub ttl_secs: u32,
    pub subject: String,
    pub email: Option<String>,
    /// A tenant user's login (keys owned by a user only).
    pub login: Option<String>,
    pub tenant: String,
    pub tenant_id: uuid::Uuid,
    pub project: String,
    pub tool: String,
}

pub type IdentityFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

/// Mints identity assertions (compact JWS). Errors never contain key
/// material.
pub trait IdentitySigner: Send + Sync {
    fn assertion<'a>(&'a self, claims: &'a AssertionClaims) -> IdentityFuture<'a>;
}
