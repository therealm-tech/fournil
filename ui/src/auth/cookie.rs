//! The cookies the UI sets, each signed with HMAC-SHA256 under a key of its own derived from
//! the session key, as API tokens are. They are signed, not encrypted: they hold nothing their
//! browser's person may not read.

use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, HeaderValue};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit as _, Mac as _};
use rand::{Rng as _, TryRng as _};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sha2::Sha256;

/// Below this many bytes, a session key file is refused.
pub const MIN_KEY_LEN: usize = 32;

const KEY_LEN: usize = 32;

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("the session key holds {0} bytes, fewer than {MIN_KEY_LEN}")]
    TooShort(usize),
    #[error("the system's random generator failed")]
    Random,
}

/// One key per cookie and one for API tokens, so that none of them passes for another.
#[derive(Clone)]
pub struct Keys {
    pub session: Key,
    pub login: Key,
    pub token: Key,
}

#[derive(Clone)]
pub struct Key([u8; KEY_LEN]);

impl std::fmt::Debug for Keys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Keys(***)")
    }
}

impl Keys {
    /// The keys derived from `master` with HKDF-SHA256.
    ///
    /// # Errors
    ///
    /// A master key shorter than [`MIN_KEY_LEN`].
    pub fn derive(master: &[u8]) -> Result<Self, KeyError> {
        if master.len() < MIN_KEY_LEN {
            return Err(KeyError::TooShort(master.len()));
        }
        let hkdf = Hkdf::<Sha256>::new(None, master);
        let expand = |info: &[u8]| {
            let mut key = sha2::digest::Output::<Sha256>::default();
            hkdf.expand(info, &mut key)
                .expect("32 bytes is within what HKDF-SHA256 expands to");
            Key(key.into())
        };
        Ok(Self {
            session: expand(b"fournil ui session cookie"),
            login: expand(b"fournil ui login cookie"),
            token: expand(b"fournil api token"),
        })
    }

    /// Keys from 32 bytes of the operating system's random generator.
    ///
    /// # Errors
    ///
    /// The generator failed.
    pub fn random() -> Result<Self, KeyError> {
        let mut master = [0; KEY_LEN];
        rand::rngs::SysRng
            .try_fill_bytes(&mut master)
            .map_err(|_| KeyError::Random)?;
        Self::derive(&master)
    }
}

/// `count` bytes of the operating system's random generator, in URL-safe base64.
pub fn random_token(count: usize) -> String {
    let mut bytes = vec![0; count];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn mac(key: &Key, body: &str) -> Hmac<Sha256> {
    let mut mac = Hmac::<Sha256>::new_from_slice(&key.0).expect("HMAC takes a key of any length");
    mac.update(body.as_bytes());
    mac
}

/// `payload` as JSON in URL-safe base64, a dot, and its MAC.
pub fn seal(key: &Key, payload: &impl Serialize) -> String {
    let json = serde_json::to_vec(payload).expect("a cookie payload serializes");
    let body = URL_SAFE_NO_PAD.encode(json);
    let tag = URL_SAFE_NO_PAD.encode(mac(key, &body).finalize().into_bytes());
    format!("{body}.{tag}")
}

/// The payload of a sealed value, `None` unless its MAC verifies: checked in constant time by
/// the MAC itself, before anything of the payload is read.
pub fn open<T: DeserializeOwned>(key: &Key, value: &str) -> Option<T> {
    let (body, tag) = value.split_once('.')?;
    let tag = URL_SAFE_NO_PAD.decode(tag).ok()?;
    mac(key, body).verify_slice(&tag).ok()?;
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(body).ok()?).ok()
}

/// The values of every cookie named `name` the request carries, in order.
pub fn values<'a>(headers: &'a HeaderMap, name: &'a str) -> impl Iterator<Item = &'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|h| h.to_str().ok())
        .flat_map(|h| h.split(';'))
        .filter_map(move |pair| {
            let (key, value) = pair.trim().split_once('=')?;
            (key == name).then_some(value)
        })
}

/// A cookie's name, where it is sent back, and whether only over HTTPS.
#[derive(Debug, Clone, Copy)]
pub struct Scope {
    pub name: &'static str,
    pub path: &'static str,
    pub secure: bool,
}

/// A `Set-Cookie` the page's scripts cannot read, sent back on a top-level navigation from
/// another site (the forge's redirect) but on no other cross-site request.
pub fn set(headers: &mut HeaderMap, scope: Scope, value: &str, max_age: i64) {
    let secure = if scope.secure { "; Secure" } else { "" };
    let cookie = format!(
        "{}={value}; Path={}; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}",
        scope.name, scope.path
    );
    headers.append(
        SET_COOKIE,
        HeaderValue::from_str(&cookie).expect("base64 and fixed attributes are valid header text"),
    );
}

/// Drops the cookie from the browser.
pub fn clear(headers: &mut HeaderMap, scope: Scope) {
    set(headers, scope, "", 0);
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::*;

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct Payload {
        login: String,
    }

    fn keys() -> Keys {
        Keys::derive(&[7; 32]).unwrap()
    }

    fn ada() -> Payload {
        Payload {
            login: "ada".into(),
        }
    }

    #[test]
    fn opens_what_it_sealed() {
        let sealed = seal(&keys().session, &ada());

        let opened: Option<Payload> = open(&keys().session, &sealed);

        assert_eq!(opened, Some(ada()));
    }

    #[test]
    fn refuses_a_payload_changed_after_sealing() {
        let sealed = seal(&keys().session, &ada());
        let (_, tag) = sealed.split_once('.').unwrap();
        let forged = URL_SAFE_NO_PAD.encode(br#"{"login":"root"}"#);

        let opened: Option<Payload> = open(&keys().session, &format!("{forged}.{tag}"));

        assert_eq!(opened, None);
    }

    #[test]
    fn refuses_a_value_sealed_under_another_key() {
        let sealed = seal(&Keys::derive(&[8; 32]).unwrap().session, &ada());

        let opened: Option<Payload> = open(&keys().session, &sealed);

        assert_eq!(opened, None);
    }

    #[test]
    fn refuses_a_login_cookie_offered_as_a_session() {
        let sealed = seal(&keys().login, &ada());

        let opened: Option<Payload> = open(&keys().session, &sealed);

        assert_eq!(opened, None);
    }

    #[test]
    fn refuses_a_truncated_mac() {
        let sealed = seal(&keys().session, &ada());

        let opened: Option<Payload> = open(&keys().session, &sealed[..sealed.len() - 4]);

        assert_eq!(opened, None);
    }

    #[test]
    fn refuses_a_session_key_shorter_than_32_bytes() {
        let result = Keys::derive(&[1; 31]);

        assert!(matches!(result, Err(KeyError::TooShort(31))));
    }

    #[test]
    fn draws_different_keys_at_each_start() {
        let first = Keys::random().unwrap();
        let second = Keys::random().unwrap();

        assert_ne!(first.session.0, second.session.0);
    }

    #[test]
    fn finds_a_cookie_among_others_and_across_headers() {
        let mut headers = HeaderMap::new();
        headers.append(COOKIE, HeaderValue::from_static("a=1; fournil_session=x.y"));
        headers.append(COOKIE, HeaderValue::from_static("fournil_session=z.w"));

        let found: Vec<_> = values(&headers, "fournil_session").collect();

        assert_eq!(found, ["x.y", "z.w"]);
    }

    #[test]
    fn sets_a_cookie_scripts_cannot_read() {
        let mut headers = HeaderMap::new();

        set(
            &mut headers,
            Scope {
                name: "fournil_session",
                path: "/",
                secure: true,
            },
            "x.y",
            60,
        );

        assert_eq!(
            headers[SET_COOKIE],
            "fournil_session=x.y; Path=/; Max-Age=60; HttpOnly; SameSite=Lax; Secure"
        );
    }
}
