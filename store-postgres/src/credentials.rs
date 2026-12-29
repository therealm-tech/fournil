//! The model providers', the forge connections' and the webhooks' credentials, sealed with HPKE (RFC 9180) to
//! the operator's public key, in its base mode with DHKEM(X25519, HKDF-SHA256), HKDF-SHA256 and
//! AES-256-GCM: whoever holds the public key seals, only the private key opens. Each ciphertext
//! is bound to its row and to where it goes: the table, its workspace, its row, and the
//! provider's kind and base URL, the forge's URL or the chat's kind are the associated data, so that one copied
//! to another row or another table, or left on a row whose kind or URL changed, does not open.
//! A run's lease holds its provider's credential sealed the same way to the gateway's own
//! public key, bound to the run and to its token. What a runner needs to start a run is sealed
//! the same way to the runner's own public key, bound to the run, its workspace and its ticket.

mod legacy;
#[cfg(test)]
pub(crate) mod tests;

use std::fs::OpenOptions;
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use domain::secret::Secret;
use hpke::{Deserializable as _, Kem as _, OpModeR, OpModeS, Serializable as _};
use uuid::Uuid;
use zeroize::{Zeroize as _, Zeroizing};

pub use legacy::{LegacyKey, LegacySealed, MIN_KEY_LEN};

use crate::leases::TokenDigest;
use crate::providers::ProviderKind;

type Kem = hpke::kem::X25519HkdfSha256;
type Kdf = hpke::kdf::HkdfSha256;
type Aead = hpke::aead::AesGcm256;
type PrivateKey = <Kem as hpke::Kem>::PrivateKey;
type PublicKey = <Kem as hpke::Kem>::PublicKey;
type EncappedKey = <Kem as hpke::Kem>::EncappedKey;

const INFO: &[u8] = b"fournil model credentials v2";
const AAD_PREFIX: &[u8] = b"fournil-provider";
const LEASE_AAD_PREFIX: &[u8] = b"fournil-gateway-lease";
const RUN_AAD_PREFIX: &[u8] = b"fournil-run-spec";
const CONNECTION_AAD_PREFIX: &[u8] = b"fournil-forge-connection";
const WEBHOOK_AAD_PREFIX: &[u8] = b"fournil-webhook";

const PRIVATE_KEY_TAG: &str = "PRIVATE KEY";
const PUBLIC_KEY_TAG: &str = "PUBLIC KEY";
/// The DER of an X25519 key up to its 32 bytes, in a PKCS#8 v1 `PrivateKeyInfo` and in a
/// `SubjectPublicKeyInfo` (RFC 8410 §7 and §10): what `openssl genpkey -algorithm X25519`
/// writes. DER has one encoding for each value, so no other prefix holds such a key.
const PRIVATE_KEY_DER_PREFIX: [u8; 16] = [
    0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x04, 0x22, 0x04, 0x20,
];
const PUBLIC_KEY_DER_PREFIX: [u8; 12] = [
    0x30, 0x2a, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x6e, 0x03, 0x21, 0x00,
];

#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("cannot read the key file {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the key file {path} does not hold an X25519 {expected} in PEM")]
    Format {
        path: PathBuf,
        expected: &'static str,
    },
    #[error("cannot write the key file {path}")]
    Write {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("the symmetric key holds {0} bytes, fewer than {MIN_KEY_LEN}")]
    TooShort(usize),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum CredentialError {
    #[error("the credential cannot be sealed")]
    Seal,
    #[error("the credential is sealed under a key that is not configured")]
    NoKey,
    #[error("the credential does not open with this key, workspace, provider and base URL")]
    Open,
}

/// The row a credential belongs to and where it goes, which its associated data names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Binding<'a> {
    pub workspace: Uuid,
    pub provider: Uuid,
    pub kind: ProviderKind,
    pub base_url: Option<&'a str>,
}

/// The forge connection a credential belongs to, what kind it is and the forge it goes to,
/// which its associated data names: the kind decides where a check sends it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConnectionBinding<'a> {
    pub workspace: Uuid,
    pub connection: Uuid,
    /// The kind as the database names it.
    pub kind: &'a str,
    pub url: &'a str,
}

/// The webhook a URL belongs to and the kind of chat it posts to, which its associated data
/// names: the kind decides which hosts it may be on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WebhookBinding<'a> {
    pub workspace: Uuid,
    pub webhook: Uuid,
    /// The kind as the database names it.
    pub kind: &'a str,
}

/// The lease a credential belongs to and where it goes, which its associated data names: a
/// credential moved to another run, or to a run whose token or base URL changed, does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LeaseBinding<'a> {
    pub run: &'a str,
    pub token: &'a TokenDigest,
    pub kind: ProviderKind,
    pub base_url: Option<&'a str>,
}

/// The run a sealed spec starts, which its associated data names: one moved to another run,
/// workspace or ticket does not open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunBinding<'a> {
    pub run: &'a str,
    pub workspace: Uuid,
    pub forge: &'a str,
    pub path: &'a str,
    pub issue: i64,
}

/// A credential sealed with HPKE, as the database keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Sealed {
    /// The public key it is sealed to.
    pub recipient: Vec<u8>,
    pub encapsulated_key: Vec<u8>,
    pub ciphertext: Vec<u8>,
}

/// A credential as the database keeps it: sealed to a public key, or with the symmetric key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stored {
    Sealed(Sealed),
    Legacy(LegacySealed),
}

/// The public key, which seals and cannot open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SealingKey(PublicKey);

impl SealingKey {
    /// The key in the PEM `SubjectPublicKeyInfo` at `path`, once it has sealed a test value:
    /// a low-order point, which no key pair has, seals nothing.
    ///
    /// # Errors
    ///
    /// A file that cannot be read, or does not hold an X25519 public key in PEM.
    ///
    /// # Panics
    ///
    /// The system's random generator failed.
    pub fn read(path: &Path) -> Result<Self, KeyError> {
        let der = decoded(&read(path)?, PUBLIC_KEY_TAG);
        der.as_deref()
            .and_then(|der| der.strip_prefix(&PUBLIC_KEY_DER_PREFIX))
            .and_then(|bytes| PublicKey::from_bytes(bytes).ok())
            .map(Self)
            .filter(Self::seals)
            .ok_or_else(|| KeyError::Format {
                path: path.to_owned(),
                expected: "public key",
            })
    }

    /// The key as a PEM `SubjectPublicKeyInfo`.
    #[must_use]
    pub fn to_pem(&self) -> String {
        let der = [&PUBLIC_KEY_DER_PREFIX[..], &self.to_bytes()].concat();
        encoded(PUBLIC_KEY_TAG, der)
    }

    /// Seals `credential` for `binding`, under a fresh ephemeral key.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Seal`] when HPKE fails, which it does not with a valid public key.
    ///
    /// # Panics
    ///
    /// The system's random generator failed.
    pub fn seal(
        &self,
        binding: Binding<'_>,
        credential: &Secret,
    ) -> Result<Sealed, CredentialError> {
        self.seal_for(&associated_data(binding), credential)
    }

    /// Seals a forge connection's `credential` for `binding`, under a fresh ephemeral key.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Seal`] when HPKE fails, which it does not with a valid public key.
    ///
    /// # Panics
    ///
    /// The system's random generator failed.
    pub fn seal_connection(
        &self,
        binding: ConnectionBinding<'_>,
        credential: &Secret,
    ) -> Result<Sealed, CredentialError> {
        self.seal_for(&connection_associated_data(binding), credential)
    }

    /// Seals a webhook's `url` for `binding`, under a fresh ephemeral key.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Seal`] when HPKE fails, which it does not with a valid public key.
    ///
    /// # Panics
    ///
    /// The system's random generator failed.
    pub fn seal_webhook(
        &self,
        binding: WebhookBinding<'_>,
        url: &Secret,
    ) -> Result<Sealed, CredentialError> {
        self.seal_for(&webhook_associated_data(binding), url)
    }

    /// Seals the `credential` of a run's lease for `binding`, under a fresh ephemeral key.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Seal`] when HPKE fails, which it does not with a valid public key.
    ///
    /// # Panics
    ///
    /// The system's random generator failed.
    pub fn seal_lease(
        &self,
        binding: LeaseBinding<'_>,
        credential: &Secret,
    ) -> Result<Sealed, CredentialError> {
        self.seal_for(&lease_associated_data(binding), credential)
    }

    /// Seals what a runner needs to start a run for `binding`, under a fresh ephemeral key.
    ///
    /// # Errors
    ///
    /// [`CredentialError::Seal`] when HPKE fails, which it does not with a valid public key.
    ///
    /// # Panics
    ///
    /// The system's random generator failed.
    pub fn seal_run(
        &self,
        binding: RunBinding<'_>,
        spec: &Secret,
    ) -> Result<Sealed, CredentialError> {
        self.seal_for(&run_associated_data(binding), spec)
    }

    fn seal_for(&self, aad: &[u8], credential: &Secret) -> Result<Sealed, CredentialError> {
        let (encapsulated_key, ciphertext) = hpke::single_shot_seal::<Aead, Kdf, Kem>(
            &OpModeS::Base,
            &self.0,
            INFO,
            credential.expose().as_bytes(),
            aad,
        )
        .map_err(|_| CredentialError::Seal)?;
        Ok(Sealed {
            recipient: self.to_bytes(),
            encapsulated_key: encapsulated_key.to_bytes().to_vec(),
            ciphertext,
        })
    }

    fn seals(&self) -> bool {
        hpke::single_shot_seal::<Aead, Kdf, Kem>(&OpModeS::Base, &self.0, INFO, &[], &[]).is_ok()
    }

    /// The key's 32 bytes, as [`Sealed::recipient`] names it.
    #[must_use]
    pub fn to_bytes(&self) -> Vec<u8> {
        self.0.to_bytes().to_vec()
    }
}

/// The private key, which opens what is sealed to its public key.
#[derive(Clone)]
pub struct OpeningKey {
    private: PrivateKey,
    public: SealingKey,
}

impl std::fmt::Debug for OpeningKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OpeningKey(***)")
    }
}

impl OpeningKey {
    /// A new key pair, from the system's random generator.
    ///
    /// # Panics
    ///
    /// The system's random generator failed.
    #[must_use]
    pub fn generate() -> Self {
        let (private, public) = Kem::gen_keypair();
        Self {
            private,
            public: SealingKey(public),
        }
    }

    /// The key in the PEM PKCS#8 `PrivateKeyInfo` at `path`.
    ///
    /// # Errors
    ///
    /// A file that cannot be read, or does not hold an X25519 private key in PEM.
    pub fn read(path: &Path) -> Result<Self, KeyError> {
        let der = decoded(&read(path)?, PRIVATE_KEY_TAG);
        der.as_deref()
            .and_then(|der| der.strip_prefix(&PRIVATE_KEY_DER_PREFIX))
            .and_then(|bytes| PrivateKey::from_bytes(bytes).ok())
            .map(|private| Self {
                public: SealingKey(Kem::sk_to_pk(&private)),
                private,
            })
            .ok_or_else(|| KeyError::Format {
                path: path.to_owned(),
                expected: "private key in PKCS#8",
            })
    }

    /// The key as a PEM PKCS#8 `PrivateKeyInfo`.
    #[must_use]
    pub fn to_pem(&self) -> Zeroizing<String> {
        let mut key = self.private.to_bytes();
        let der = [&PRIVATE_KEY_DER_PREFIX[..], &key].concat();
        key.zeroize();
        Zeroizing::new(encoded(PRIVATE_KEY_TAG, der))
    }

    /// The public key that seals what this key opens.
    #[must_use]
    pub fn sealing_key(&self) -> &SealingKey {
        &self.public
    }

    /// Opens a credential sealed for `binding`.
    ///
    /// # Errors
    ///
    /// [`CredentialError::NoKey`] for one sealed to another public key,
    /// [`CredentialError::Open`] for one sealed for another binding, or altered.
    pub fn open(&self, binding: Binding<'_>, sealed: &Sealed) -> Result<Secret, CredentialError> {
        self.open_for(&associated_data(binding), sealed)
    }

    /// Opens the credential of a run's lease sealed for `binding`.
    ///
    /// # Errors
    ///
    /// [`CredentialError::NoKey`] for one sealed to another public key,
    /// [`CredentialError::Open`] for one sealed for another binding, or altered.
    pub fn open_lease(
        &self,
        binding: LeaseBinding<'_>,
        sealed: &Sealed,
    ) -> Result<Secret, CredentialError> {
        self.open_for(&lease_associated_data(binding), sealed)
    }

    /// Opens what a runner needs to start a run, sealed for `binding`.
    ///
    /// # Errors
    ///
    /// [`CredentialError::NoKey`] for one sealed to another public key,
    /// [`CredentialError::Open`] for one sealed for another binding, or altered.
    pub fn open_run(
        &self,
        binding: RunBinding<'_>,
        sealed: &Sealed,
    ) -> Result<Secret, CredentialError> {
        self.open_for(&run_associated_data(binding), sealed)
    }

    fn open_for(&self, aad: &[u8], sealed: &Sealed) -> Result<Secret, CredentialError> {
        if sealed.recipient != self.public.to_bytes() {
            return Err(CredentialError::NoKey);
        }
        let encapsulated_key =
            EncappedKey::from_bytes(&sealed.encapsulated_key).map_err(|_| CredentialError::Open)?;
        let plaintext = hpke::single_shot_open::<Aead, Kdf, Kem>(
            &OpModeR::Base,
            &self.private,
            &encapsulated_key,
            INFO,
            &sealed.ciphertext,
            aad,
        )
        .map_err(|_| CredentialError::Open)?;
        String::from_utf8(plaintext)
            .map(Secret::new)
            .map_err(|_| CredentialError::Open)
    }

    /// Writes the private key to `private_path`, readable by its owner only, then the public
    /// key to `public_path`. Neither file may exist; when the public key cannot be written, the
    /// private key file is removed.
    ///
    /// # Errors
    ///
    /// A file that exists or cannot be written.
    pub fn write(&self, private_path: &Path, public_path: &Path) -> Result<(), KeyError> {
        write_new(private_path, 0o600, self.to_pem().as_bytes())?;
        write_new(public_path, 0o644, self.public.to_pem().as_bytes()).inspect_err(|_| {
            std::fs::remove_file(private_path).ok();
        })
    }
}

/// The keys the scheduler opens credentials with: the current private key, the previous ones
/// of a rotation, and the symmetric key. Only the current key's public key seals.
#[derive(Debug, Clone)]
pub struct Keyring {
    current: OpeningKey,
    previous: Vec<OpeningKey>,
    legacy: Option<LegacyKey>,
}

impl Keyring {
    #[must_use]
    pub fn new(current: OpeningKey, previous: Vec<OpeningKey>, legacy: Option<LegacyKey>) -> Self {
        Self {
            current,
            previous,
            legacy,
        }
    }

    /// The public key credentials are sealed to again.
    #[must_use]
    pub fn sealing_key(&self) -> &SealingKey {
        self.current.sealing_key()
    }

    /// Whether `stored` is sealed otherwise than to the current public key.
    #[must_use]
    pub fn is_stale(&self, stored: &Stored) -> bool {
        match stored {
            Stored::Sealed(sealed) => sealed.recipient != self.current.public.to_bytes(),
            Stored::Legacy(_) => true,
        }
    }

    /// Opens `stored` with the private key of the public key it is sealed to, or with the
    /// symmetric key.
    ///
    /// # Errors
    ///
    /// [`CredentialError::NoKey`] when the keyring lacks the key it is sealed under,
    /// [`CredentialError::Open`] when that key does not open it for `binding`.
    pub fn open(&self, binding: Binding<'_>, stored: &Stored) -> Result<Secret, CredentialError> {
        match stored {
            Stored::Sealed(sealed) => self.key_of(sealed)?.open(binding, sealed),
            Stored::Legacy(sealed) => self
                .legacy
                .as_ref()
                .ok_or(CredentialError::NoKey)?
                .open(binding, sealed),
        }
    }

    /// Opens a forge connection's credential with the private key of the public key it is
    /// sealed to. No forge connection is ever sealed with the symmetric key.
    ///
    /// # Errors
    ///
    /// [`CredentialError::NoKey`] when the keyring lacks the key it is sealed to,
    /// [`CredentialError::Open`] when that key does not open it for `binding`.
    pub fn open_connection(
        &self,
        binding: ConnectionBinding<'_>,
        sealed: &Sealed,
    ) -> Result<Secret, CredentialError> {
        self.key_of(sealed)?
            .open_for(&connection_associated_data(binding), sealed)
    }

    /// Opens a webhook's URL with the private key of the public key it is sealed to.
    ///
    /// # Errors
    ///
    /// [`CredentialError::NoKey`] when the keyring lacks the key it is sealed to,
    /// [`CredentialError::Open`] when that key does not open it for `binding`.
    pub fn open_webhook(
        &self,
        binding: WebhookBinding<'_>,
        sealed: &Sealed,
    ) -> Result<Secret, CredentialError> {
        self.key_of(sealed)?
            .open_for(&webhook_associated_data(binding), sealed)
    }

    fn key_of(&self, sealed: &Sealed) -> Result<&OpeningKey, CredentialError> {
        std::iter::once(&self.current)
            .chain(&self.previous)
            .find(|key| key.public.to_bytes() == sealed.recipient)
            .ok_or(CredentialError::NoKey)
    }
}

fn read(path: &Path) -> Result<Zeroizing<String>, KeyError> {
    std::fs::read_to_string(path)
        .map(Zeroizing::new)
        .map_err(|source| KeyError::Read {
            path: path.to_owned(),
            source,
        })
}

/// The DER of the PEM block of `text`, when its tag is `tag`.
fn decoded(text: &str, tag: &str) -> Option<Zeroizing<Vec<u8>>> {
    let block = pem::parse(text).ok()?;
    (block.tag() == tag).then(|| Zeroizing::new(block.into_contents()))
}

/// The PEM block of `der`, which is zeroed once encoded.
fn encoded(tag: &str, der: Vec<u8>) -> String {
    let config = pem::EncodeConfig::new().set_line_ending(pem::LineEnding::LF);
    let block = pem::Pem::new(tag, der);
    let text = pem::encode_config(&block, config);
    Zeroizing::new(block.into_contents());
    text
}

fn write_new(path: &Path, mode: u32, contents: &[u8]) -> Result<(), KeyError> {
    let error = |source| KeyError::Write {
        path: path.to_owned(),
        source,
    };
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(path)
        .map_err(error)?;
    file.write_all(contents)
        .and_then(|()| file.sync_all())
        .map_err(|source| {
            std::fs::remove_file(path).ok();
            error(source)
        })
}

/// The ids have a fixed length and the kind a length byte; the base URL comes last, after a
/// byte saying whether there is one, so that no two bindings make the same bytes.
fn associated_data(binding: Binding<'_>) -> Vec<u8> {
    let kind = binding.kind.as_str().as_bytes();
    let kind_len = u8::try_from(kind.len()).expect("a provider kind is a short name");
    [
        AAD_PREFIX,
        binding.workspace.as_bytes(),
        binding.provider.as_bytes(),
        &[kind_len],
        kind,
        &base_url_bytes(binding.base_url),
    ]
    .concat()
}

/// The prefixes differ before either ends, the ids have a fixed length and the kind a length
/// byte, and the URL comes last, so that no binding of a connection makes the bytes of another,
/// or of a provider's.
fn connection_associated_data(binding: ConnectionBinding<'_>) -> Vec<u8> {
    let kind = binding.kind.as_bytes();
    let kind_len = u8::try_from(kind.len()).expect("a connection kind is a short name");
    [
        CONNECTION_AAD_PREFIX,
        binding.workspace.as_bytes(),
        binding.connection.as_bytes(),
        &[kind_len],
        kind,
        binding.url.as_bytes(),
    ]
    .concat()
}

/// The ids have a fixed length and the kind comes last.
fn webhook_associated_data(binding: WebhookBinding<'_>) -> Vec<u8> {
    [
        WEBHOOK_AAD_PREFIX,
        binding.workspace.as_bytes(),
        binding.webhook.as_bytes(),
        binding.kind.as_bytes(),
    ]
    .concat()
}

/// The digest has a fixed length, the run and the kind a length before them, and the base URL
/// comes last, so that no two bindings make the same bytes.
fn lease_associated_data(binding: LeaseBinding<'_>) -> Vec<u8> {
    let run = binding.run.as_bytes();
    let kind = binding.kind.as_str().as_bytes();
    let kind_len = u8::try_from(kind.len()).expect("a provider kind is a short name");
    [
        LEASE_AAD_PREFIX,
        binding.token,
        &(run.len() as u64).to_be_bytes(),
        run,
        &[kind_len],
        kind,
        &base_url_bytes(binding.base_url),
    ]
    .concat()
}

/// Each name after its length, so that no two bindings share their bytes.
fn run_associated_data(binding: RunBinding<'_>) -> Vec<u8> {
    let mut data = [RUN_AAD_PREFIX, binding.workspace.as_bytes()].concat();
    data.extend(binding.issue.to_be_bytes());
    for name in [binding.run, binding.forge, binding.path] {
        data.extend((name.len() as u64).to_be_bytes());
        data.extend(name.as_bytes());
    }
    data
}

/// A byte saying whether there is a base URL, then the URL.
fn base_url_bytes(base_url: Option<&str>) -> Vec<u8> {
    match base_url {
        Some(url) => [&[1], url.as_bytes()].concat(),
        None => vec![0],
    }
}
