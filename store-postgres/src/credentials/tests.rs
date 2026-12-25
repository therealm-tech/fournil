use std::os::unix::fs::PermissionsExt as _;

use super::*;

/// Two credentials sealed with the symmetric key derived from 32 bytes of 7, by the code that
/// sealed them that way, in the workspace [`WORKSPACE`](legacy_vectors::WORKSPACE).
pub(crate) mod legacy_vectors {
    use super::*;

    pub(crate) const WORKSPACE: &str = "0193a5b0-0000-7000-8000-000000000001";

    pub(crate) struct Vector {
        pub(crate) provider: &'static str,
        pub(crate) base_url: Option<&'static str>,
        pub(crate) credential: &'static str,
        nonce: &'static str,
        ciphertext: &'static str,
    }

    impl Vector {
        pub(crate) fn sealed(&self) -> LegacySealed {
            LegacySealed {
                nonce: hex(self.nonce),
                ciphertext: hex(self.ciphertext),
            }
        }
    }

    pub(crate) const ANTHROPIC: Vector = Vector {
        provider: "0193a5b0-0000-7000-8000-0000000000a1",
        base_url: None,
        credential: "sk-ant-api03-legacy",
        nonce: "41980c1b9f06c4cc92be0ccf",
        ciphertext: "ab00e04f2fb4e698a7114d0c45d4b1a11d87cb1e6c5a79bc9fbac36469c9a64faee615",
    };

    pub(crate) const ENDPOINT: Vector = Vector {
        provider: "0193a5b0-0000-7000-8000-0000000000a2",
        base_url: Some("https://llm.internal.example/v1"),
        credential: "sk-legacy-endpoint",
        nonce: "0938904a1397a3859234a263",
        ciphertext: "bc1079339915237aa0507a409383751f25ad892ae50829a470dc36c5cb3a840f67b5",
    };

    pub(crate) fn key() -> LegacyKey {
        LegacyKey::derive(&[7; 32]).unwrap()
    }
}

fn hex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
        .collect()
}

/// RFC 7748 §6.1: Alice's private key, and her public key as `openssl pkey -pubout` writes it.
const ALICE_PRIVATE_KEY: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
const ALICE_PUBLIC_PEM: &str = "-----BEGIN PUBLIC KEY-----
MCowBQYDK2VuAyEAhSDwCYkwp1R0i33ctD73Wg2/Og0mOBr066SpjqqbTmo=
-----END PUBLIC KEY-----
";

const BASE_URL: Option<&str> = Some("https://llm.internal.example/v1");

/// An OpenAI-compatible provider at [`BASE_URL`].
fn binding(workspace: Uuid, provider: Uuid) -> Binding<'static> {
    Binding {
        workspace,
        provider,
        kind: ProviderKind::OpenaiCompatible,
        base_url: BASE_URL,
    }
}

fn sealed(key: &SealingKey, workspace: Uuid, provider: Uuid) -> Sealed {
    key.seal(
        binding(workspace, provider),
        &Secret::new("sk-ant-api03-secret"),
    )
    .unwrap()
}

/// The binding of a credential of [`legacy_vectors`].
fn legacy_binding(vector: &legacy_vectors::Vector, kind: ProviderKind) -> Binding<'static> {
    Binding {
        workspace: uuid(legacy_vectors::WORKSPACE),
        provider: uuid(vector.provider),
        kind,
        base_url: vector.base_url,
    }
}

fn uuid(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap()
}

#[test]
fn opens_what_its_public_key_sealed_for_the_same_row() {
    let key = OpeningKey::generate();
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed(key.sealing_key(), workspace, provider);

    let opened = key.open(binding(workspace, provider), &sealed).unwrap();

    assert_eq!(opened.expose(), "sk-ant-api03-secret");
}

#[test]
fn keeps_the_credential_out_of_the_ciphertext() {
    let key = OpeningKey::generate();

    let sealed = sealed(key.sealing_key(), Uuid::now_v7(), Uuid::now_v7());

    assert!(
        !sealed
            .ciphertext
            .windows(6)
            .any(|window| window == b"secret")
    );
}

#[test]
fn draws_a_new_ephemeral_key_for_each_seal() {
    let key = OpeningKey::generate();
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());

    let sealed = [(); 2].map(|()| sealed(key.sealing_key(), workspace, provider));

    assert_ne!(sealed[0].encapsulated_key, sealed[1].encapsulated_key);
}

#[test]
fn names_the_public_key_it_seals_to() {
    let key = OpeningKey::generate();

    let sealed = sealed(key.sealing_key(), Uuid::now_v7(), Uuid::now_v7());

    assert_eq!(sealed.recipient, key.sealing_key().to_bytes());
}

#[test]
fn cannot_open_with_the_public_key_alone() {
    let key = OpeningKey::generate();
    let public = key.sealing_key();
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed(public, workspace, provider);
    let private = PrivateKey::from_bytes(&public.to_bytes()).unwrap();
    let posing = OpeningKey {
        private,
        public: public.clone(),
    };

    let opened = posing.open(binding(workspace, provider), &sealed);

    assert!(matches!(opened, Err(CredentialError::Open)));
}

#[test]
fn reads_the_public_key_openssl_writes_for_a_private_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("alice.pub");
    std::fs::write(&path, ALICE_PUBLIC_PEM).unwrap();
    let private = PrivateKey::from_bytes(&hex(ALICE_PRIVATE_KEY)).unwrap();

    let read = SealingKey::read(&path).unwrap();

    assert_eq!(read, SealingKey(Kem::sk_to_pk(&private)));
}

#[test]
fn refuses_a_low_order_public_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("zero.pub");
    let der = [&PUBLIC_KEY_DER_PREFIX[..], &[0; 32]].concat();
    std::fs::write(&path, encoded(PUBLIC_KEY_TAG, der)).unwrap();

    let read = SealingKey::read(&path);

    assert!(matches!(read, Err(KeyError::Format { .. })));
}

#[test]
fn does_not_read_a_public_key_file_as_a_private_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("credentials.pub");
    std::fs::write(&path, OpeningKey::generate().sealing_key().to_pem()).unwrap();

    let read = OpeningKey::read(&path);

    assert!(matches!(read, Err(KeyError::Format { .. })));
}

#[test]
fn does_not_open_what_is_sealed_to_another_public_key() {
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed(OpeningKey::generate().sealing_key(), workspace, provider);

    let opened = OpeningKey::generate().open(binding(workspace, provider), &sealed);

    assert!(matches!(opened, Err(CredentialError::NoKey)));
}

#[test]
fn does_not_open_with_another_private_key_that_claims_the_recipient() {
    let key = OpeningKey::generate();
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed(key.sealing_key(), workspace, provider);
    let impostor = OpeningKey {
        private: OpeningKey::generate().private,
        public: key.sealing_key().clone(),
    };

    let opened = impostor.open(binding(workspace, provider), &sealed);

    assert!(matches!(opened, Err(CredentialError::Open)));
}

#[test]
fn does_not_open_for_another_workspace() {
    let key = OpeningKey::generate();
    let provider = Uuid::now_v7();
    let sealed = sealed(key.sealing_key(), Uuid::now_v7(), provider);

    let opened = key.open(binding(Uuid::now_v7(), provider), &sealed);

    assert!(matches!(opened, Err(CredentialError::Open)));
}

#[test]
fn does_not_open_for_another_provider() {
    let key = OpeningKey::generate();
    let workspace = Uuid::now_v7();
    let sealed = sealed(key.sealing_key(), workspace, Uuid::now_v7());

    let opened = key.open(binding(workspace, Uuid::now_v7()), &sealed);

    assert!(matches!(opened, Err(CredentialError::Open)));
}

#[test]
fn does_not_open_for_another_base_url() {
    let key = OpeningKey::generate();
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed(key.sealing_key(), workspace, provider);

    let opened = key.open(
        Binding {
            base_url: Some("https://llm.internal.example/attacker/v1"),
            ..binding(workspace, provider)
        },
        &sealed,
    );

    assert!(matches!(opened, Err(CredentialError::Open)));
}

#[test]
fn does_not_open_without_the_base_url_it_was_sealed_for() {
    let key = OpeningKey::generate();
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed(key.sealing_key(), workspace, provider);

    let opened = key.open(
        Binding {
            base_url: None,
            ..binding(workspace, provider)
        },
        &sealed,
    );

    assert!(matches!(opened, Err(CredentialError::Open)));
}

#[test]
fn does_not_open_for_another_kind() {
    let key = OpeningKey::generate();
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed(key.sealing_key(), workspace, provider);

    let opened = key.open(
        Binding {
            kind: ProviderKind::AnthropicApiKey,
            ..binding(workspace, provider)
        },
        &sealed,
    );

    assert!(matches!(opened, Err(CredentialError::Open)));
}

#[test]
fn does_not_open_an_altered_ciphertext() {
    let key = OpeningKey::generate();
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
    let mut sealed = sealed(key.sealing_key(), workspace, provider);
    sealed.ciphertext[0] ^= 1;

    let opened = key.open(binding(workspace, provider), &sealed);

    assert!(matches!(opened, Err(CredentialError::Open)));
}

#[test]
fn reads_back_the_key_pair_it_writes() {
    let dir = tempfile::tempdir().unwrap();
    let (private, public) = (dir.path().join("key.pem"), dir.path().join("key.pub"));
    let key = OpeningKey::generate();
    key.write(&private, &public).unwrap();
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());

    let sealed = sealed(&SealingKey::read(&public).unwrap(), workspace, provider);

    let opened = OpeningKey::read(&private)
        .unwrap()
        .open(binding(workspace, provider), &sealed);
    assert_eq!(opened.unwrap().expose(), "sk-ant-api03-secret");
}

#[test]
fn writes_the_private_key_readable_by_its_owner_only() {
    let dir = tempfile::tempdir().unwrap();
    let private = dir.path().join("key.pem");

    OpeningKey::generate()
        .write(&private, &dir.path().join("key.pub"))
        .unwrap();

    let mode = std::fs::metadata(&private).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
}

#[test]
fn refuses_to_overwrite_a_key_file() {
    let dir = tempfile::tempdir().unwrap();
    let private = dir.path().join("key.pem");
    std::fs::write(&private, "kept").unwrap();

    let written = OpeningKey::generate().write(&private, &dir.path().join("key.pub"));

    assert!(matches!(written, Err(KeyError::Write { .. })));
    assert_eq!(std::fs::read_to_string(&private).unwrap(), "kept");
}

#[test]
fn hides_the_private_key_from_debug() {
    let printed = format!("{:?}", OpeningKey::generate());

    assert_eq!(printed, "OpeningKey(***)");
}

const GITLAB: &str = "https://gitlab.example";

fn connection(workspace: Uuid, connection: Uuid, url: &str) -> ConnectionBinding<'_> {
    ConnectionBinding {
        workspace,
        connection,
        kind: "gitlab_token",
        url,
    }
}

fn sealed_connection(key: &SealingKey, workspace: Uuid, row: Uuid) -> Sealed {
    key.seal_connection(
        connection(workspace, row, GITLAB),
        &Secret::new("glpat-secret"),
    )
    .unwrap()
}

#[test]
fn opens_a_connection_s_credential_for_the_same_row_and_url() {
    let key = OpeningKey::generate();
    let keyring = Keyring::new(key.clone(), Vec::new(), None);
    let (workspace, row) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed_connection(key.sealing_key(), workspace, row);

    let opened = keyring.open_connection(connection(workspace, row, GITLAB), &sealed);

    assert_eq!(opened.unwrap().expose(), "glpat-secret");
}

#[test]
fn does_not_open_a_connection_s_credential_for_another_url() {
    let key = OpeningKey::generate();
    let keyring = Keyring::new(key.clone(), Vec::new(), None);
    let (workspace, row) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed_connection(key.sealing_key(), workspace, row);

    let opened = keyring.open_connection(
        connection(workspace, row, "https://gitlab.evil.example"),
        &sealed,
    );

    assert_eq!(opened.unwrap_err(), CredentialError::Open);
}

#[test]
fn does_not_open_a_connection_s_credential_for_another_kind() {
    let key = OpeningKey::generate();
    let keyring = Keyring::new(key.clone(), Vec::new(), None);
    let (workspace, row) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed_connection(key.sealing_key(), workspace, row);
    let as_github = ConnectionBinding {
        kind: "github_token",
        ..connection(workspace, row, GITLAB)
    };

    let opened = keyring.open_connection(as_github, &sealed);

    assert_eq!(opened.unwrap_err(), CredentialError::Open);
}

#[test]
fn does_not_open_a_provider_s_credential_as_a_connection_s() {
    let key = OpeningKey::generate();
    let keyring = Keyring::new(key.clone(), Vec::new(), None);
    let (workspace, row) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed(key.sealing_key(), workspace, row);

    let opened = keyring.open_connection(connection(workspace, row, BASE_URL.unwrap()), &sealed);

    assert_eq!(opened.unwrap_err(), CredentialError::Open);
}

#[test]
fn opens_with_the_previous_key_a_connection_s_credential_sealed_to_it() {
    let previous = OpeningKey::generate();
    let keyring = Keyring::new(OpeningKey::generate(), vec![previous.clone()], None);
    let (workspace, row) = (Uuid::now_v7(), Uuid::now_v7());
    let sealed = sealed_connection(previous.sealing_key(), workspace, row);

    let opened = keyring.open_connection(connection(workspace, row, GITLAB), &sealed);

    assert_eq!(opened.unwrap().expose(), "glpat-secret");
}

#[test]
fn opens_with_the_previous_key_what_is_sealed_to_it() {
    let previous = OpeningKey::generate();
    let keyring = Keyring::new(OpeningKey::generate(), vec![previous.clone()], None);
    let (workspace, provider) = (Uuid::now_v7(), Uuid::now_v7());
    let stored = Stored::Sealed(sealed(previous.sealing_key(), workspace, provider));

    let opened = keyring.open(binding(workspace, provider), &stored);

    assert_eq!(opened.unwrap().expose(), "sk-ant-api03-secret");
}

#[test]
fn finds_stale_what_a_previous_key_sealed() {
    let previous = OpeningKey::generate();
    let keyring = Keyring::new(OpeningKey::generate(), vec![previous.clone()], None);

    let stale = keyring.is_stale(&Stored::Sealed(sealed(
        previous.sealing_key(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    )));

    assert!(stale);
}

#[test]
fn finds_fresh_what_the_current_key_sealed() {
    let current = OpeningKey::generate();
    let keyring = Keyring::new(current.clone(), Vec::new(), None);

    let stale = keyring.is_stale(&Stored::Sealed(sealed(
        current.sealing_key(),
        Uuid::now_v7(),
        Uuid::now_v7(),
    )));

    assert!(!stale);
}

#[test]
fn opens_with_the_symmetric_key_what_it_sealed() {
    let keyring = Keyring::new(
        OpeningKey::generate(),
        Vec::new(),
        Some(legacy_vectors::key()),
    );
    let vector = legacy_vectors::ENDPOINT;

    let opened = keyring.open(
        legacy_binding(&vector, ProviderKind::OpenaiCompatible),
        &Stored::Legacy(vector.sealed()),
    );

    assert_eq!(opened.unwrap().expose(), vector.credential);
}

#[test]
fn does_not_open_what_the_symmetric_key_sealed_without_it() {
    let keyring = Keyring::new(OpeningKey::generate(), Vec::new(), None);
    let vector = legacy_vectors::ANTHROPIC;

    let opened = keyring.open(
        legacy_binding(&vector, ProviderKind::AnthropicApiKey),
        &Stored::Legacy(vector.sealed()),
    );

    assert!(matches!(opened, Err(CredentialError::NoKey)));
}

#[test]
fn does_not_open_with_the_symmetric_key_for_another_provider() {
    let vector = legacy_vectors::ANTHROPIC;

    let opened = legacy_vectors::key().open(
        Binding {
            provider: Uuid::now_v7(),
            ..legacy_binding(&vector, ProviderKind::AnthropicApiKey)
        },
        &vector.sealed(),
    );

    assert!(matches!(opened, Err(CredentialError::Open)));
}

#[test]
fn refuses_a_symmetric_key_shorter_than_32_bytes() {
    let derived = LegacyKey::derive(&[7; 31]);

    assert!(matches!(derived, Err(KeyError::TooShort(31))));
}

#[test]
fn removes_the_private_key_when_the_public_key_cannot_be_written() {
    let dir = tempfile::tempdir().unwrap();
    let (private, public) = (dir.path().join("key.pem"), dir.path().join("key.pub"));
    std::fs::write(&public, "kept").unwrap();

    let written = OpeningKey::generate().write(&private, &public);

    assert!(matches!(written, Err(KeyError::Write { .. })));
    assert!(!private.exists());
}

const LEASE: LeaseBinding<'static> = LeaseBinding {
    run: "r1",
    token: &[1; 32],
    kind: ProviderKind::OpenaiCompatible,
    base_url: BASE_URL,
};

#[test]
fn opens_the_credential_of_the_lease_it_was_sealed_for() {
    let key = OpeningKey::generate();
    let credential = Secret::new("sk-secret");
    let sealed = key.sealing_key().seal_lease(LEASE, &credential).unwrap();

    let opened = key.open_lease(LEASE, &sealed).unwrap();

    assert_eq!(opened, credential);
}

#[test]
fn opens_no_credential_moved_to_another_lease() {
    let key = OpeningKey::generate();
    let sealed = key
        .sealing_key()
        .seal_lease(LEASE, &Secret::new("sk-secret"))
        .unwrap();
    let others = [
        ("run", LeaseBinding { run: "r2", ..LEASE }),
        (
            "token",
            LeaseBinding {
                token: &[2; 32],
                ..LEASE
            },
        ),
        (
            "kind",
            LeaseBinding {
                kind: ProviderKind::AnthropicApiKey,
                ..LEASE
            },
        ),
        (
            "base URL",
            LeaseBinding {
                base_url: Some("https://attacker.example/v1"),
                ..LEASE
            },
        ),
    ];

    for (changed, binding) in others {
        let opened = key.open_lease(binding, &sealed);

        assert!(
            matches!(opened, Err(CredentialError::Open)),
            "another {changed}: {opened:?}"
        );
    }
}
