//! Password rules and Argon2id hashing for local (password-signing) accounts.
//!
//! Common-password list (`common_passwords.txt`): the "10k-most-common" list
//! from SecLists (https://github.com/danielmiessler/SecLists, MIT licence),
//! lowercased and de-duplicated, plus a small supplement of longer entries
//! (12+ characters, e.g. repeated words and keyboard walks) written here
//! because the public list is mostly short and short entries are already
//! refused by the length rule.

use std::collections::HashSet;
use std::sync::LazyLock;

use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use argon2::Argon2;
use forge_core::ValidationErrors;

const MIN_LENGTH: usize = 12;

static COMMON: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    include_str!("common_passwords.txt")
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect()
});

/// Checked against when an account has no hash, so a missing account costs
/// the same Argon2 work as a wrong password.
static DUMMY_HASH: LazyLock<String> = LazyLock::new(|| {
    hash_password("dummy password for timing equalisation").expect("argon2 with default params")
});

/// Length (characters) of at least 12, not a common password, not the login.
/// No composition rules.
pub fn check_password(pw: &str, login: &str) -> Result<(), ValidationErrors> {
    if pw.chars().count() < MIN_LENGTH {
        return Err(ValidationErrors::single(
            "password",
            format!("must be at least {MIN_LENGTH} characters"),
        ));
    }
    let lower = pw.trim().to_lowercase();
    if lower == login.trim().to_lowercase() {
        return Err(ValidationErrors::single(
            "password",
            "must not be the same as the login",
        ));
    }
    if COMMON.contains(lower.as_str()) || COMMON.contains(pw.to_lowercase().as_str()) {
        return Err(ValidationErrors::single(
            "password",
            "is too common; choose another",
        ));
    }
    Ok(())
}

/// Argon2id (crate defaults) PHC string with a fresh random salt.
pub fn hash_password(pw: &str) -> anyhow::Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(pw.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| anyhow::anyhow!("hashing password: {e}"))
}

/// True if `pw` matches `hash`. With `None` it does the same work against a
/// fixed dummy hash and returns false. A malformed hash is false, not a panic.
pub fn verify_password(pw: &str, hash: Option<&str>) -> bool {
    let Some(stored) = hash else {
        if let Ok(parsed) = PasswordHash::new(&DUMMY_HASH) {
            let _ = Argon2::default().verify_password(pw.as_bytes(), &parsed);
        }
        return false;
    };
    match PasswordHash::new(stored) {
        Ok(parsed) => Argon2::default()
            .verify_password(pw.as_bytes(), &parsed)
            .is_ok(),
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn eleven_chars_refused() {
        let e = check_password("abcdefghijk", "bob").unwrap_err();
        assert!(e.has("password"));
    }

    #[test]
    fn twelve_chars_fine() {
        assert!(check_password("correct horse", "bob").is_ok());
        assert!(check_password("xk3-9vQ-zm72", "bob").is_ok());
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        // 11 characters, 22 bytes.
        assert!(check_password("ééééééééééé", "bob").is_err());
    }

    #[test]
    fn common_password_refused() {
        let e = check_password("PasswordPassword", "bob").unwrap_err();
        assert!(e.has("password"));
        assert!(check_password("123456789012", "bob").is_err());
    }

    #[test]
    fn login_as_password_refused() {
        let login = "Administrator.Example";
        assert!(check_password("administrator.example", login).is_err());
        assert!(check_password("  ADMINISTRATOR.EXAMPLE ", &format!(" {login} ")).is_err());
    }

    #[test]
    fn no_composition_rules() {
        assert!(check_password("alllowercaseletters", "bob").is_ok());
        assert!(check_password("    spaces only    ", "bob").is_ok());
    }

    #[test]
    fn hash_then_verify() {
        let h = hash_password("a fine passphrase").unwrap();
        assert!(h.starts_with("$argon2id$"));
        assert!(verify_password("a fine passphrase", Some(&h)));
        assert_ne!(h, hash_password("a fine passphrase").unwrap());
    }

    #[test]
    fn wrong_password_false() {
        let h = hash_password("a fine passphrase").unwrap();
        assert!(!verify_password("another passphrase", Some(&h)));
    }

    #[test]
    fn missing_hash_false() {
        assert!(!verify_password("anything at all", None));
        assert!(!verify_password(
            "anything at all",
            Some("not a phc string")
        ));
    }
}
