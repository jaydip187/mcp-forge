//! Hosted-mode building blocks with no HTTP server in them: envelope
//! encryption of tenant secrets, tenant policy checks and rate limits.

#[cfg(feature = "pg")]
pub mod dek;
#[cfg(feature = "pg")]
pub mod identity;
pub mod keys;
pub mod limits;
pub mod oidc;
#[cfg(feature = "pg")]
pub mod ownership;
pub mod password;
pub mod policy;
pub mod redis;
pub mod rollout;
#[cfg(feature = "pg")]
pub mod rotation;
pub mod sealing;
#[cfg(feature = "pg")]
pub mod secrets;
mod sigv4;
#[cfg(feature = "pg")]
pub mod tokens;
pub mod webhooks;

/// A boxed, sendable future (key providers are used as trait objects).
pub type BoxFuture<'a, T> = std::pin::Pin<Box<dyn std::future::Future<Output = T> + Send + 'a>>;

/// A fresh 256-bit key from the system's secure randomness.
pub fn random_key() -> zeroize::Zeroizing<[u8; 32]> {
    use ring::rand::SecureRandom;
    let mut k = zeroize::Zeroizing::new([0u8; 32]);
    ring::rand::SystemRandom::new()
        .fill(&mut k[..])
        .expect("system randomness");
    k
}
