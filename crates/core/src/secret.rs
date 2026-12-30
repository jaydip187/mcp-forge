use std::fmt;
use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Deserializer, Serialize};

/// A reference to a secret (`env:NAME` or `keyring:NAME`), never the secret itself.
///
/// Parsing rejects anything else, so raw secret values cannot reach the store.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize)]
#[serde(into = "String")]
pub struct SecretRef(String);

impl SecretRef {
    pub const SCHEMES: [&'static str; 3] = ["env", "keyring", "sealed"];

    pub fn parse(s: &str) -> Result<Self, String> {
        let Some((scheme, name)) = s.split_once(':') else {
            return Err(
                "must be a reference, not a raw secret: `env:NAME`, `keyring:NAME`, or `sealed:NAME` in hosted mode".into(),
            );
        };
        if !Self::SCHEMES.contains(&scheme) {
            return Err(format!(
                "unknown secret scheme `{scheme}`; use `env:`, `keyring:`, or `sealed:` in hosted mode"
            ));
        }
        if name.is_empty() || name.len() > 256 || name.chars().any(char::is_whitespace) {
            return Err("secret name must be 1–256 characters without whitespace".into());
        }
        Ok(Self(s.to_owned()))
    }

    pub fn scheme(&self) -> &str {
        self.0.split_once(':').map_or("", |(s, _)| s)
    }

    pub fn name(&self) -> &str {
        self.0.split_once(':').map_or("", |(_, n)| n)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Turns a [`SecretRef`] into the secret value at call time.
///
/// Resolution is async; an implementation that blocks (the OS keyring) moves
/// that work off the runtime itself. Error messages must never contain the
/// secret value.
pub trait SecretResolver: Send + Sync {
    fn resolve<'a>(&'a self, ctx: &'a SecretCtx, r: &'a SecretRef) -> SecretFuture<'a>;

    /// Whether errors shown to the caller must not tell what `r` points to,
    /// because someone else than the caller's side manages it.
    fn hides_details<'a>(
        &'a self,
        _ctx: &'a SecretCtx,
        _r: &'a SecretRef,
    ) -> Pin<Box<dyn Future<Output = bool> + Send + 'a>> {
        Box::pin(async { false })
    }

    /// [`resolve`](Self::resolve), with what
    /// [`hides_details`](Self::hides_details) said at that moment: the secret
    /// may be handed to someone else while the call uses it.
    fn resolve_hiding<'a>(&'a self, ctx: &'a SecretCtx, r: &'a SecretRef) -> HidingFuture<'a> {
        Box::pin(async move { (self.resolve(ctx, r).await, false) })
    }
}

/// What a call says when a secret the operator manages isn't set.
pub const WAITING_ON_PROVIDER: &str = "this tool is waiting on your provider";

/// What a resolver returns (the same shape as `futures::future::BoxFuture`).
pub type SecretFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

/// A [`SecretFuture`] that also tells whether to hide details.
pub type HidingFuture<'a> =
    Pin<Box<dyn Future<Output = (Result<String, String>, bool)> + Send + 'a>>;

/// Who a secret is being resolved for. Only the project: a hosted resolver
/// looks the tenant up from the project, which callers can't forge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SecretCtx {
    pub project_id: uuid::Uuid,
}

impl fmt::Display for SecretRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<SecretRef> for String {
    fn from(r: SecretRef) -> Self {
        r.0
    }
}

impl<'de> Deserialize<'de> for SecretRef {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        SecretRef::parse(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
#[path = "../tests/unit/secret.rs"]
mod tests;
