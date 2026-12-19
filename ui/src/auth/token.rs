//! The secrets fournil hands out and keeps only the SHA-256 of: API tokens, `fournil_` and 32
//! random bytes, and the invitation and reset links, 32 random bytes. A stolen copy of the
//! database holds none of them.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use domain::secret::Secret;
use rand::TryRng as _;
use sha2::{Digest as _, Sha256};
use store_postgres::accounts::Digest;

/// What every API token starts with, so that a secret scanner spots one that leaked.
pub const PREFIX: &str = "fournil_";

const BYTES: usize = 32;
/// 32 bytes in URL-safe base64 without padding.
const ENCODED: usize = 43;

/// A secret just drawn: shown once, and stored as its digest.
#[derive(Debug)]
pub struct Drawn {
    pub secret: Secret,
    pub digest: Digest,
}

#[derive(Debug, thiserror::Error)]
#[error("the system's random generator failed")]
pub struct RandomError;

/// 32 bytes of the operating system's generator in URL-safe base64, after `prefix`.
///
/// # Errors
///
/// The generator failed.
pub fn draw(prefix: &str) -> Result<Drawn, RandomError> {
    let mut bytes = [0; BYTES];
    rand::rngs::SysRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| RandomError)?;
    let secret = format!("{prefix}{}", URL_SAFE_NO_PAD.encode(bytes));
    Ok(Drawn {
        digest: Sha256::digest(secret.as_bytes()).into(),
        secret: Secret::new(secret),
    })
}

/// The digest of a secret [`draw`] could have made with `prefix`, `None` for any other value:
/// a malformed one is refused before it reaches the database.
#[must_use]
pub fn digest(prefix: &str, value: &str) -> Option<Digest> {
    let encoded = value.strip_prefix(prefix)?;
    let shaped = encoded.len() == ENCODED
        && encoded
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    shaped.then(|| Sha256::digest(value.as_bytes()).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draws_a_prefixed_token_of_32_random_bytes() {
        let drawn = draw(PREFIX).unwrap();

        let encoded = drawn.secret.expose().strip_prefix(PREFIX).unwrap();
        assert_eq!(URL_SAFE_NO_PAD.decode(encoded).unwrap().len(), 32);
    }

    #[test]
    fn finds_the_digest_it_drew() {
        let drawn = draw(PREFIX).unwrap();

        let found = digest(PREFIX, drawn.secret.expose());

        assert_eq!(found, Some(drawn.digest));
    }

    #[test]
    fn keeps_the_sha256_of_the_whole_token() {
        let drawn = draw(PREFIX).unwrap();

        let expected: Digest = Sha256::digest(drawn.secret.expose().as_bytes()).into();
        assert_eq!(drawn.digest, expected);
    }

    #[test]
    fn draws_a_different_secret_each_time() {
        let first = draw("").unwrap();
        let second = draw("").unwrap();

        assert_ne!(first.digest, second.digest);
    }

    #[test]
    fn refuses_a_value_without_the_prefix_or_of_another_shape() {
        let drawn = draw(PREFIX).unwrap();
        let token = drawn.secret.expose();

        assert_eq!(digest(PREFIX, &token[PREFIX.len()..]), None);
        assert_eq!(digest(PREFIX, &token[..token.len() - 1]), None);
        assert_eq!(digest(PREFIX, &format!("{token}A")), None);
        assert_eq!(
            digest(PREFIX, &format!("{PREFIX}.{}", "A".repeat(42))),
            None
        );
    }
}
