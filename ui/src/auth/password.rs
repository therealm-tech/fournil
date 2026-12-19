//! Passwords: Argon2id at the library's defaults, OWASP's first minimum (19 MiB, two passes,
//! one lane), kept as the PHC string that carries the parameters and the salt.

use argon2::password_hash::phc::PasswordHash;
use argon2::password_hash::{PasswordHasher as _, PasswordVerifier as _};
use argon2::{Algorithm, Argon2, Params, Version};

/// The shortest password taken, in characters.
pub const MIN_CHARS: usize = 12;
/// The longest password taken, in bytes: Argon2 reads every byte, so an unbounded password
/// costs the server whatever its sender likes.
pub const MAX_BYTES: usize = 1024;

/// What a password proved against a stored hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// It matches; `rehash` when the hash was made with other parameters than today's.
    Valid {
        rehash: bool,
    },
    Invalid,
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Weak {
    #[error("a password has {MIN_CHARS} characters or more")]
    TooShort,
    #[error("a password has {MAX_BYTES} bytes or fewer")]
    TooLong,
}

/// Whether `password` may be set: long enough, and short enough to hash.
///
/// # Errors
///
/// Fewer than [`MIN_CHARS`] characters, or more than [`MAX_BYTES`] bytes.
pub fn check(password: &str) -> Result<(), Weak> {
    if password.len() > MAX_BYTES {
        Err(Weak::TooLong)
    } else if password.chars().count() < MIN_CHARS {
        Err(Weak::TooShort)
    } else {
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct Hasher {
    argon2: Argon2<'static>,
    /// A hash of no password, checked when an email matches no account, so that its answer
    /// takes as long as a wrong password's.
    decoy: String,
}

impl Default for Hasher {
    fn default() -> Self {
        Self::new(Params::default())
    }
}

impl Hasher {
    #[must_use]
    pub fn new(params: Params) -> Self {
        let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
        let decoy = argon2
            .hash_password(b"fournil decoy password")
            .expect("Argon2id hashes with valid parameters")
            .to_string();
        Self { argon2, decoy }
    }

    /// The PHC string of `password`, under a salt of 16 bytes from the operating system.
    ///
    /// # Panics
    ///
    /// When the operating system's random generator fails.
    #[must_use]
    pub fn hash(&self, password: &str) -> String {
        self.argon2
            .hash_password(password.as_bytes())
            .expect("Argon2id hashes any password under MAX_BYTES")
            .to_string()
    }

    /// Checks `password` against `stored`; a stored value that is no PHC string proves
    /// nothing.
    #[must_use]
    pub fn verify(&self, password: &str, stored: &str) -> Verdict {
        let Ok(hash) = PasswordHash::new(stored) else {
            return Verdict::Invalid;
        };
        if password.len() > MAX_BYTES
            || self
                .argon2
                .verify_password(password.as_bytes(), &hash)
                .is_err()
        {
            return Verdict::Invalid;
        }
        Verdict::Valid {
            rehash: !self.current(&hash),
        }
    }

    /// Spends what a verification spends, for an email that matches no account.
    pub fn verify_decoy(&self, password: &str) {
        let _ = self.verify(password, &self.decoy);
    }

    /// Whether `hash` was made by this hasher's algorithm, version and costs. The costs alone:
    /// `Params` read from a hash also holds its output length, which this hasher leaves unset.
    fn current(&self, hash: &PasswordHash) -> bool {
        let ours = self.argon2.params();
        hash.algorithm == Algorithm::Argon2id.ident()
            && hash.version == Some(Version::V0x13.into())
            && Params::try_from(hash).is_ok_and(|p| {
                (p.m_cost(), p.t_cost(), p.p_cost())
                    == (ours.m_cost(), ours.t_cost(), ours.p_cost())
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The cheapest parameters Argon2 takes, so that the tests run fast.
    fn cheap() -> Params {
        Params::new(Params::MIN_M_COST, Params::MIN_T_COST, 1, None).unwrap()
    }

    fn hasher() -> Hasher {
        Hasher::new(cheap())
    }

    #[test]
    fn verifies_the_password_it_hashed() {
        let hasher = hasher();
        let stored = hasher.hash("correct horse battery");

        let verdict = hasher.verify("correct horse battery", &stored);

        assert_eq!(verdict, Verdict::Valid { rehash: false });
    }

    #[test]
    fn refuses_another_password() {
        let hasher = hasher();
        let stored = hasher.hash("correct horse battery");

        let verdict = hasher.verify("correct horse battery!", &stored);

        assert_eq!(verdict, Verdict::Invalid);
    }

    #[test]
    fn stores_an_argon2id_phc_string_with_a_salt_of_its_own() {
        let hasher = hasher();

        let first = hasher.hash("correct horse battery");
        let second = hasher.hash("correct horse battery");

        assert!(first.starts_with("$argon2id$v=19$"), "{first}");
        assert_ne!(first, second);
    }

    #[test]
    fn asks_to_rehash_a_hash_made_with_other_parameters() {
        let stored = Hasher::new(cheap()).hash("correct horse battery");
        let stronger = Hasher::new(Params::new(Params::MIN_M_COST * 2, 1, 1, None).unwrap());

        let verdict = stronger.verify("correct horse battery", &stored);

        assert_eq!(verdict, Verdict::Valid { rehash: true });
    }

    #[test]
    fn defaults_to_owasps_first_argon2id_minimum() {
        let params = Hasher::default().argon2.params().clone();

        assert_eq!(
            (params.m_cost(), params.t_cost(), params.p_cost()),
            (19 * 1024, 2, 1)
        );
    }

    #[test]
    fn proves_nothing_with_a_stored_value_that_is_no_phc_string() {
        let verdict = hasher().verify("correct horse battery", "plaintext");

        assert_eq!(verdict, Verdict::Invalid);
    }

    #[test]
    fn takes_twelve_characters_counted_as_characters_not_bytes() {
        assert_eq!(check("ééééééééééé"), Err(Weak::TooShort));
        assert_eq!(check("éééééééééééé"), Ok(()));
    }

    #[test]
    fn refuses_a_password_longer_than_it_hashes() {
        let long = "a".repeat(MAX_BYTES + 1);

        assert_eq!(check(&long), Err(Weak::TooLong));
    }
}
