use std::collections::HashMap;

use domain::secret::Secret;
use jiff::{SignedDuration, Timestamp};
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde::Serialize;

use crate::GithubError;

/// GitHub accepts an app JWT for at most ten minutes, and its clock may be behind ours.
const JWT_LIFETIME: SignedDuration = SignedDuration::from_mins(9);
const CLOCK_DRIFT: SignedDuration = SignedDuration::from_secs(60);
/// An installation token lives an hour; renewing it this early keeps a long call from
/// outliving it.
pub(crate) const TOKEN_RENEWAL_MARGIN: SignedDuration = SignedDuration::from_mins(5);

/// The GitHub App's identity: what signs the JWT that mints installation tokens.
pub(crate) struct AppKey {
    app_id: u64,
    key: EncodingKey,
}

/// What every request is authenticated with.
pub(crate) enum Auth {
    /// A GitHub App, whose installation on a repository's owner gives the token.
    App {
        key: AppKey,
        installations: tokio::sync::Mutex<Installations>,
    },
    /// A fine-grained personal access token, whoever the owner is.
    Token(Secret),
}

#[derive(Serialize)]
struct Claims {
    iat: i64,
    exp: i64,
    iss: String,
}

impl AppKey {
    pub(crate) fn new(app_id: u64, private_key_pem: &Secret) -> Result<Self, GithubError> {
        let key = EncodingKey::from_rsa_pem(private_key_pem.expose().as_bytes())
            .map_err(GithubError::PrivateKey)?;
        Ok(Self { app_id, key })
    }

    /// GitHub signs app JWTs with RS256 only.
    pub(crate) fn jwt(&self, now: Timestamp) -> Result<Secret, GithubError> {
        let claims = Claims {
            iat: (now - CLOCK_DRIFT).as_second(),
            exp: (now + JWT_LIFETIME).as_second(),
            iss: self.app_id.to_string(),
        };
        jsonwebtoken::encode(&Header::new(Algorithm::RS256), &claims, &self.key)
            .map(Secret::new)
            .map_err(GithubError::PrivateKey)
    }
}

#[derive(Clone)]
pub(crate) struct InstallationToken {
    pub(crate) token: Secret,
    pub(crate) expires_at: Timestamp,
}

impl InstallationToken {
    pub(crate) fn is_fresh(&self, now: Timestamp) -> bool {
        now + TOKEN_RENEWAL_MARGIN < self.expires_at
    }
}

/// The installations of the app, by lowercased account login, and their current tokens.
#[derive(Default)]
pub(crate) struct Installations {
    pub(crate) by_owner: HashMap<String, u64>,
    pub(crate) tokens: HashMap<u64, InstallationToken>,
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::OnceLock;

    use aws_lc_rs::encoding::AsDer;
    use aws_lc_rs::rsa::{KeyPair, KeySize};
    use aws_lc_rs::signature::KeyPair as _;
    use jsonwebtoken::{DecodingKey, Validation};
    use serde::Deserialize;

    use super::*;

    struct TestKey {
        pem: String,
        public_der: Vec<u8>,
    }

    fn test_key() -> &'static TestKey {
        static KEY: OnceLock<TestKey> = OnceLock::new();
        KEY.get_or_init(|| {
            let pair = KeyPair::generate(KeySize::Rsa2048).unwrap();
            let der = AsDer::<aws_lc_rs::encoding::Pkcs8V1Der>::as_der(&pair).unwrap();
            TestKey {
                pem: pem::encode(&pem::Pem::new("PRIVATE KEY", der.as_ref())),
                public_der: pair.public_key().as_ref().to_vec(),
            }
        })
    }

    /// A throwaway RSA key in PEM, generated once per test run.
    pub(crate) fn test_private_key() -> Secret {
        Secret::new(test_key().pem.clone())
    }

    #[derive(Deserialize)]
    struct Decoded {
        iat: i64,
        exp: i64,
        iss: String,
    }

    #[test]
    fn signs_a_short_lived_rs256_jwt_issued_by_the_app() {
        let key = AppKey::new(42, &test_private_key()).unwrap();
        let now = Timestamp::from_second(1_800_000_000).unwrap();

        let jwt = key.jwt(now).unwrap();

        let mut validation = Validation::new(Algorithm::RS256);
        validation.validate_exp = false;
        validation.set_required_spec_claims(&["iss"]);
        let decoded = jsonwebtoken::decode::<Decoded>(
            jwt.expose(),
            &DecodingKey::from_rsa_der(&test_key().public_der),
            &validation,
        )
        .unwrap()
        .claims;
        assert_eq!(decoded.iss, "42");
        assert_eq!(decoded.iat, 1_800_000_000 - 60);
        assert_eq!(decoded.exp, 1_800_000_000 + 9 * 60);
    }

    #[test]
    fn refuses_a_key_that_is_not_rsa_pem() {
        let garbage = Secret::new("not a key");

        let result = AppKey::new(42, &garbage);

        assert!(matches!(result, Err(GithubError::PrivateKey(_))));
    }

    #[test]
    fn a_token_is_renewed_five_minutes_before_it_expires() {
        let expires_at = Timestamp::from_second(1_800_003_600).unwrap();
        let token = InstallationToken {
            token: Secret::new("ghs_x"),
            expires_at,
        };
        let instants = [
            expires_at - SignedDuration::from_mins(6),
            expires_at - SignedDuration::from_mins(5),
            expires_at,
        ];

        let fresh = instants.map(|now| token.is_fresh(now));

        assert_eq!(fresh, [true, false, false]);
    }
}
