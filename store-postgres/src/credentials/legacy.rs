//! The symmetric key credentials may be sealed under: AES-256-GCM, under a key derived with
//! HKDF-SHA256 from the operator's `legacy_key_file`. It only opens, so that `fournil standalone` seals
//! what it opens again, to the public key.

use std::path::Path;

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead as _, KeyInit as _, Nonce, Payload};
use domain::secret::Secret;
use hkdf::Hkdf;
use sha2::Sha256;
use uuid::Uuid;
use zeroize::Zeroizing;

use super::{AAD_PREFIX, Binding, CredentialError, KeyError, base_url_bytes};

/// Below this many bytes, a symmetric key file is refused.
pub const MIN_KEY_LEN: usize = 32;

const INFO: &[u8] = b"fournil model credentials v1";

/// A credential sealed with the symmetric key, as the database keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacySealed {
    pub nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

/// The symmetric key, which opens and no longer seals.
#[derive(Clone)]
pub struct LegacyKey(Aes256Gcm);

impl std::fmt::Debug for LegacyKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LegacyKey(***)")
    }
}

impl LegacyKey {
    /// The key derived from `master` with HKDF-SHA256, under an info of its own.
    ///
    /// # Errors
    ///
    /// A master key shorter than [`MIN_KEY_LEN`].
    ///
    /// # Panics
    ///
    /// Never: HKDF-SHA256 expands to up to 8160 bytes, and AES-256 takes 32.
    pub fn derive(master: &[u8]) -> Result<Self, KeyError> {
        if master.len() < MIN_KEY_LEN {
            return Err(KeyError::TooShort(master.len()));
        }
        let mut key = Zeroizing::new([0; 32]);
        Hkdf::<Sha256>::new(None, master)
            .expand(INFO, key.as_mut_slice())
            .expect("32 bytes is within what HKDF-SHA256 expands to");
        Ok(Self(
            Aes256Gcm::new_from_slice(key.as_slice()).expect("AES-256 takes a 32-byte key"),
        ))
    }

    /// The key derived from the bytes of the file at `path`, read as they are.
    ///
    /// # Errors
    ///
    /// A file that cannot be read, or holds fewer than [`MIN_KEY_LEN`] bytes.
    pub fn read(path: &Path) -> Result<Self, KeyError> {
        let master = Zeroizing::new(std::fs::read(path).map_err(|source| KeyError::Read {
            path: path.to_owned(),
            source,
        })?);
        Self::derive(&master)
    }

    /// Opens a credential sealed for the workspace, the provider and the base URL of
    /// `binding`, which named no kind.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Open`] for one sealed under another key, for another row or for
    /// another base URL.
    pub fn open(
        &self,
        binding: Binding<'_>,
        sealed: &LegacySealed,
    ) -> Result<Secret, CredentialError> {
        let nonce = Nonce::<Aes256Gcm>::try_from(sealed.nonce.as_slice())
            .map_err(|_| CredentialError::Open)?;
        let aad = associated_data(binding.workspace, binding.provider, binding.base_url);
        let plaintext = self
            .0
            .decrypt(
                &nonce,
                Payload {
                    msg: &sealed.ciphertext,
                    aad: &aad,
                },
            )
            .map_err(|_| CredentialError::Open)?;
        String::from_utf8(plaintext)
            .map(Secret::new)
            .map_err(|_| CredentialError::Open)
    }
}

fn associated_data(workspace: Uuid, provider: Uuid, base_url: Option<&str>) -> Vec<u8> {
    [
        AAD_PREFIX,
        workspace.as_bytes(),
        provider.as_bytes(),
        &base_url_bytes(base_url),
    ]
    .concat()
}
