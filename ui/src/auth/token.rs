//! API tokens: `fournil_<payload>.<tag>`, the payload the identities of the session that
//! created it, as JSON in URL-safe base64, the tag its full HMAC-SHA256 under a key of its own.
//! Nothing stores them: the signature is the proof, the operator's `revoked_tokens` the
//! exception.

use std::collections::BTreeSet;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use domain::ports::forge::ForgeAccount;
use domain::repo::ForgeId;
use domain::secret::Secret;
use hmac::Mac as _;
use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::cookie::{Key, mac};

/// What every token starts with, so that a secret scanner spots one that leaked.
pub const PREFIX: &str = "fournil_";
const VERSION: u32 = 1;
/// Far above a token of one identity per forge: longer, it is refused before any MAC.
const MAX_LEN: usize = 4096;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Payload {
    v: u32,
    id: Uuid,
    identities: Vec<PayloadIdentity>,
    iat: i64,
    exp: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct PayloadIdentity {
    forge: String,
    account_id: String,
}

/// Signs and checks API tokens, under the key derived from `--session-key-file`.
pub struct Tokens {
    key: Key,
    revoked: BTreeSet<Uuid>,
}

impl std::fmt::Debug for Tokens {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tokens")
            .field("revoked", &self.revoked.len())
            .finish_non_exhaustive()
    }
}

/// A token just signed: shown once to whoever asked, and kept nowhere.
#[derive(Debug)]
pub struct Minted {
    pub token: Secret,
    pub id: Uuid,
    pub expires: Timestamp,
}

/// A token whose signature, version, expiry and id hold.
#[derive(Debug, PartialEq, Eq)]
pub struct Verified {
    pub id: Uuid,
    /// One account id per forge, each forge once.
    pub identities: Vec<(ForgeId, u64)>,
    pub expires: Timestamp,
}

/// Why a token proves nothing. The caller only ever learns that it does not.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    Malformed,
    Signature,
    Version,
    Expired,
    Revoked(Uuid),
}

impl Tokens {
    #[must_use]
    pub fn new(key: Key, revoked: BTreeSet<Uuid>) -> Self {
        Self { key, revoked }
    }

    /// A token for `identities`, at most one per forge, valid for `lifetime` from `now`.
    #[must_use]
    pub fn mint(
        &self,
        identities: &[ForgeAccount],
        now: Timestamp,
        lifetime: SignedDuration,
    ) -> Minted {
        let id = Uuid::now_v7();
        let expires = now + lifetime;
        let payload = Payload {
            v: VERSION,
            id,
            identities: identities
                .iter()
                .map(|a| PayloadIdentity {
                    forge: a.forge.0.clone(),
                    account_id: a.id.to_string(),
                })
                .collect(),
            iat: now.as_second(),
            exp: expires.as_second(),
        };
        let json = serde_json::to_vec(&payload).expect("a token payload serializes");
        let signed = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(json));
        let tag = URL_SAFE_NO_PAD.encode(mac(&self.key, &signed).finalize().into_bytes());
        Minted {
            token: Secret::new(format!("{signed}.{tag}")),
            id,
            expires,
        }
    }

    /// Checks, in this order, the prefix and the shape, the full tag in constant time before
    /// anything of the payload is decoded, the payload and its version, its expiry, and that
    /// the operator did not revoke it.
    ///
    /// # Errors
    ///
    /// Any token that proves nothing, with why, for the logs only.
    pub fn verify(&self, token: &str, now: Timestamp) -> Result<Verified, Refused> {
        if token.len() > MAX_LEN {
            return Err(Refused::Malformed);
        }
        let body = token.strip_prefix(PREFIX).ok_or(Refused::Malformed)?;
        let (payload, tag) = body.split_once('.').ok_or(Refused::Malformed)?;
        let tag = URL_SAFE_NO_PAD
            .decode(tag)
            .map_err(|_| Refused::Malformed)?;
        let signed = &token[..PREFIX.len() + payload.len()];
        mac(&self.key, signed)
            .verify_slice(&tag)
            .map_err(|_| Refused::Signature)?;
        let payload: Payload = URL_SAFE_NO_PAD
            .decode(payload)
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok())
            .ok_or(Refused::Malformed)?;
        if payload.v != VERSION {
            return Err(Refused::Version);
        }
        if payload.exp <= now.as_second() {
            return Err(Refused::Expired);
        }
        if self.revoked.contains(&payload.id) {
            return Err(Refused::Revoked(payload.id));
        }
        let expires = Timestamp::from_second(payload.exp).map_err(|_| Refused::Malformed)?;
        let mut forges = BTreeSet::new();
        let identities = payload
            .identities
            .into_iter()
            .map(|i| {
                let id = i.account_id.parse().map_err(|_| Refused::Malformed)?;
                let forge = ForgeId(i.forge);
                if forges.insert(forge.clone()) {
                    Ok((forge, id))
                } else {
                    Err(Refused::Malformed)
                }
            })
            .collect::<Result<Vec<_>, _>>()?;
        if identities.is_empty() {
            return Err(Refused::Malformed);
        }
        Ok(Verified {
            id: payload.id,
            identities,
            expires,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::cookie::Keys;
    use super::*;

    fn tokens() -> Tokens {
        Tokens::new(Keys::derive(&[3; 32]).unwrap().token, BTreeSet::new())
    }

    fn ada() -> ForgeAccount {
        ForgeAccount {
            forge: ForgeId("github".into()),
            id: 42,
            login: "ada".into(),
        }
    }

    fn grace() -> ForgeAccount {
        ForgeAccount {
            forge: ForgeId("corp".into()),
            id: 7,
            login: "grace".into(),
        }
    }

    fn now() -> Timestamp {
        "2026-12-14T10:00:00Z".parse().unwrap()
    }

    fn minted(identities: &[ForgeAccount]) -> Minted {
        tokens().mint(identities, now(), SignedDuration::from_hours(24))
    }

    /// The token, its payload replaced by `payload` and signed again under `key`.
    fn signed(key: &Key, payload: &serde_json::Value) -> String {
        let signed = format!("{PREFIX}{}", URL_SAFE_NO_PAD.encode(payload.to_string()));
        let tag = URL_SAFE_NO_PAD.encode(mac(key, &signed).finalize().into_bytes());
        format!("{signed}.{tag}")
    }

    fn key() -> Key {
        Keys::derive(&[3; 32]).unwrap().token
    }

    #[test]
    fn verifies_what_it_minted_with_every_identity() {
        let minted = minted(&[ada(), grace()]);

        let verified = tokens().verify(minted.token.expose(), now());

        assert_eq!(
            verified,
            Ok(Verified {
                id: minted.id,
                identities: vec![(ForgeId("github".into()), 42), (ForgeId("corp".into()), 7)],
                expires: now() + SignedDuration::from_hours(24),
            })
        );
    }

    #[test]
    fn writes_a_payload_its_bearer_can_read_without_the_login() {
        let minted = minted(&[ada()]);

        let payload = minted
            .token
            .expose()
            .strip_prefix(PREFIX)
            .and_then(|t| t.split_once('.'))
            .map(|(p, _)| URL_SAFE_NO_PAD.decode(p).unwrap())
            .unwrap();

        let payload: serde_json::Value = serde_json::from_slice(&payload).unwrap();
        assert_eq!(
            payload,
            serde_json::json!({
                "v": 1,
                "id": minted.id.to_string(),
                "identities": [{"forge": "github", "accountId": "42"}],
                "iat": now().as_second(),
                "exp": minted.expires.as_second(),
            })
        );
    }

    #[test]
    fn draws_a_version_7_id() {
        let minted = minted(&[ada()]);

        assert_eq!(minted.id.get_version_num(), 7);
    }

    #[test]
    fn refuses_a_token_without_its_prefix() {
        let minted = minted(&[ada()]);

        let verified = tokens().verify(&minted.token.expose()[PREFIX.len()..], now());

        assert_eq!(verified, Err(Refused::Malformed));
    }

    #[test]
    fn refuses_a_changed_tag() {
        let token = minted(&[ada()]).token.expose().to_owned();
        let (signed, tag) = token.rsplit_once('.').unwrap();
        let flipped = if tag.ends_with('A') { 'B' } else { 'A' };
        let changed = format!("{signed}.{}{flipped}", &tag[..tag.len() - 1]);

        let verified = tokens().verify(&changed, now());

        assert_eq!(verified, Err(Refused::Signature));
    }

    #[test]
    fn refuses_a_truncated_tag() {
        let token = minted(&[ada()]).token.expose().to_owned();
        let (signed, tag) = token.rsplit_once('.').unwrap();
        let truncated = URL_SAFE_NO_PAD.encode(&URL_SAFE_NO_PAD.decode(tag).unwrap()[..16]);

        let verified = tokens().verify(&format!("{signed}.{truncated}"), now());

        assert_eq!(verified, Err(Refused::Signature));
    }

    #[test]
    fn refuses_a_changed_payload_under_the_original_tag() {
        let token = minted(&[ada()]).token.expose().to_owned();
        let (_, tag) = token.rsplit_once('.').unwrap();
        let forged = signed(
            &Keys::derive(&[4; 32]).unwrap().token,
            &serde_json::json!({"v": 1, "id": Uuid::now_v7(), "identities": [{"forge": "github", "accountId": "1"}], "iat": 0, "exp": 4_000_000_000_i64}),
        );
        let (forged, _) = forged.rsplit_once('.').unwrap();

        let verified = tokens().verify(&format!("{forged}.{tag}"), now());

        assert_eq!(verified, Err(Refused::Signature));
    }

    #[test]
    fn refuses_a_token_signed_with_a_cookie_key() {
        let keys = Keys::derive(&[3; 32]).unwrap();
        let payload = serde_json::json!({"v": 1, "id": Uuid::now_v7(), "identities": [{"forge": "github", "accountId": "42"}], "iat": 0, "exp": 4_000_000_000_i64});

        let verified = tokens().verify(&signed(&keys.session, &payload), now());

        assert_eq!(verified, Err(Refused::Signature));
    }

    #[test]
    fn refuses_an_unknown_version() {
        let payload = serde_json::json!({"v": 2, "id": Uuid::now_v7(), "identities": [{"forge": "github", "accountId": "42"}], "iat": 0, "exp": 4_000_000_000_i64});

        let verified = tokens().verify(&signed(&key(), &payload), now());

        assert_eq!(verified, Err(Refused::Version));
    }

    #[test]
    fn refuses_an_expired_token() {
        let minted = minted(&[ada()]);

        let verified = tokens().verify(minted.token.expose(), minted.expires);

        assert_eq!(verified, Err(Refused::Expired));
    }

    #[test]
    fn refuses_a_token_the_operator_revoked() {
        let minted = minted(&[ada()]);
        let tokens = Tokens::new(key(), BTreeSet::from([minted.id]));

        let verified = tokens.verify(minted.token.expose(), now());

        assert_eq!(verified, Err(Refused::Revoked(minted.id)));
    }

    #[test]
    fn refuses_two_identities_on_one_forge() {
        let payload = serde_json::json!({"v": 1, "id": Uuid::now_v7(), "identities": [{"forge": "github", "accountId": "42"}, {"forge": "github", "accountId": "43"}], "iat": 0, "exp": 4_000_000_000_i64});

        let verified = tokens().verify(&signed(&key(), &payload), now());

        assert_eq!(verified, Err(Refused::Malformed));
    }

    #[test]
    fn refuses_a_token_with_no_identity() {
        let payload = serde_json::json!({"v": 1, "id": Uuid::now_v7(), "identities": [], "iat": 0, "exp": 4_000_000_000_i64});

        let verified = tokens().verify(&signed(&key(), &payload), now());

        assert_eq!(verified, Err(Refused::Malformed));
    }

    #[test]
    fn refuses_an_oversized_token_before_any_mac() {
        let token = format!("{PREFIX}{}", "A".repeat(MAX_LEN));

        let verified = tokens().verify(&token, now());

        assert_eq!(verified, Err(Refused::Malformed));
    }
}
