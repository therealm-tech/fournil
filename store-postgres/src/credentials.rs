//! The model providers' credentials, sealed with AES-256-GCM under a key derived from the
//! operator's key file, which never enters the database. Each ciphertext is bound to its row:
//! its workspace and its provider are the associated data, so that one copied to another row
//! does not open.

use std::path::{Path, PathBuf};

use aes_gcm::Aes256Gcm;
use aes_gcm::aead::{Aead as _, Generate as _, KeyInit as _, Nonce, Payload};
use domain::secret::Secret;
use hkdf::Hkdf;
use sha2::Sha256;
use uuid::Uuid;

/// Below this many bytes, a key file is refused.
pub const MIN_KEY_LEN: usize = 32;

const INFO: &[u8] = b"fournil model credentials v1";
const AAD_PREFIX: &[u8] = b"fournil-provider";

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("cannot read the model credentials key file {path}")]
    File {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the model credentials key holds {0} bytes, fewer than {MIN_KEY_LEN}")]
    TooShort(usize),
}

#[derive(Debug, thiserror::Error)]
pub enum CredentialError {
    #[error("the system's random generator failed")]
    Random,
    #[error("the credential does not open with this key, workspace and provider")]
    Open,
    #[error("the credential cannot be sealed")]
    Seal,
}

/// The key that seals and opens the credentials.
#[derive(Clone)]
pub struct CredentialKey(Aes256Gcm);

impl std::fmt::Debug for CredentialKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CredentialKey(***)")
    }
}

/// A credential as the database keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    pub nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

impl CredentialKey {
    /// The key derived from `master` with HKDF-SHA256, under an info of its own: no other key
    /// of fournil is derived the same way.
    ///
    /// # Errors
    ///
    /// A master key shorter than [`MIN_KEY_LEN`].
    ///
    /// # Panics
    ///
    /// Never: HKDF-SHA256 expands to up to 8160 bytes, and the key takes 32.
    pub fn derive(master: &[u8]) -> Result<Self, KeyError> {
        if master.len() < MIN_KEY_LEN {
            return Err(KeyError::TooShort(master.len()));
        }
        let mut key = aes_gcm::Key::<Aes256Gcm>::default();
        Hkdf::<Sha256>::new(None, master)
            .expand(INFO, &mut key)
            .expect("32 bytes is within what HKDF-SHA256 expands to");
        Ok(Self(Aes256Gcm::new(&key)))
    }

    /// The key derived from the bytes of the file at `path`, read as they are.
    ///
    /// # Errors
    ///
    /// A file that cannot be read, or holds fewer than [`MIN_KEY_LEN`] bytes.
    pub fn read(path: &Path) -> Result<Self, KeyError> {
        let master = std::fs::read(path).map_err(|source| KeyError::File {
            path: path.to_owned(),
            source,
        })?;
        Self::derive(&master)
    }

    /// Seals `credential` for the provider `provider` of the workspace `workspace`, under a
    /// fresh nonce.
    ///
    /// # Errors
    ///
    /// The system's random generator failed.
    pub fn seal(
        &self,
        workspace: Uuid,
        provider: Uuid,
        credential: &Secret,
    ) -> Result<Sealed, CredentialError> {
        let nonce = Nonce::<Aes256Gcm>::try_generate().map_err(|_| CredentialError::Random)?;
        let aad = associated_data(workspace, provider);
        let ciphertext = self
            .0
            .encrypt(
                &nonce,
                Payload {
                    msg: credential.expose().as_bytes(),
                    aad: &aad,
                },
            )
            .map_err(|_| CredentialError::Seal)?;
        Ok(Sealed {
            nonce: nonce.to_vec(),
            ciphertext,
        })
    }

    /// Opens a credential sealed for the provider `provider` of the workspace `workspace`.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Open`] for one sealed under another key, or for another row.
    pub fn open(
        &self,
        workspace: Uuid,
        provider: Uuid,
        sealed: &Sealed,
    ) -> Result<Secret, CredentialError> {
        let nonce = Nonce::<Aes256Gcm>::try_from(sealed.nonce.as_slice())
            .map_err(|_| CredentialError::Open)?;
        let aad = associated_data(workspace, provider);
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

fn associated_data(workspace: Uuid, provider: Uuid) -> Vec<u8> {
    [AAD_PREFIX, workspace.as_bytes(), provider.as_bytes()].concat()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(byte: u8) -> CredentialKey {
        CredentialKey::derive(&[byte; 32]).unwrap()
    }

    fn sealed(key: &CredentialKey, workspace: Uuid, provider: Uuid) -> Sealed {
        key.seal(workspace, provider, &Secret::new("sk-ant-api03-secret"))
            .unwrap()
    }

    #[test]
    fn opens_what_it_sealed_for_the_same_row() {
        let key = key(7);
        let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
        let sealed = sealed(&key, workspace, provider);

        let opened = key.open(workspace, provider, &sealed).unwrap();

        assert_eq!(opened.expose(), "sk-ant-api03-secret");
    }

    #[test]
    fn keeps_the_credential_out_of_the_ciphertext() {
        let key = key(7);

        let sealed = sealed(&key, Uuid::now_v7(), Uuid::now_v7());

        assert!(
            !sealed
                .ciphertext
                .windows(6)
                .any(|window| window == b"secret")
        );
    }

    #[test]
    fn draws_a_new_nonce_for_each_seal() {
        let key = key(7);
        let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());

        let sealed = [(); 2].map(|()| sealed(&key, workspace, provider));

        assert_ne!(sealed[0].nonce, sealed[1].nonce);
    }

    #[test]
    fn does_not_open_for_another_workspace() {
        let key = key(7);
        let provider = Uuid::now_v7();
        let sealed = sealed(&key, Uuid::now_v7(), provider);

        let opened = key.open(Uuid::now_v7(), provider, &sealed);

        assert!(matches!(opened, Err(CredentialError::Open)));
    }

    #[test]
    fn does_not_open_for_another_provider() {
        let key = key(7);
        let workspace = Uuid::now_v7();
        let sealed = sealed(&key, workspace, Uuid::now_v7());

        let opened = key.open(workspace, Uuid::now_v7(), &sealed);

        assert!(matches!(opened, Err(CredentialError::Open)));
    }

    #[test]
    fn does_not_open_under_another_key() {
        let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
        let sealed = sealed(&key(7), workspace, provider);

        let opened = key(8).open(workspace, provider, &sealed);

        assert!(matches!(opened, Err(CredentialError::Open)));
    }

    #[test]
    fn refuses_a_key_shorter_than_32_bytes() {
        let derived = CredentialKey::derive(&[7; 31]);

        assert!(matches!(derived, Err(KeyError::TooShort(31))));
    }

    #[test]
    fn hides_the_key_from_debug() {
        let printed = format!("{:?}", key(7));

        assert_eq!(printed, "CredentialKey(***)");
    }
}
