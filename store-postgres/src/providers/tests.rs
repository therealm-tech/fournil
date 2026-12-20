use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::LazyLock;

use domain::budget::{Amount, Unit};
use domain::run::Usd;
use sqlx::PgPool;

use super::*;
use crate::MIGRATOR;
use crate::accounts::Accounts;
use crate::credentials::OpeningKey;
use crate::credentials::tests::legacy_vectors::{self, Vector};
use crate::profiles::{Budget, ModelChoice, ModelRole, ProfileSettings, Profiles};
use crate::workspaces::Workspaces;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

static OPENING: LazyLock<OpeningKey> = LazyLock::new(OpeningKey::generate);

/// The public key every test seals to.
pub(crate) fn key() -> &'static SealingKey {
    OPENING.sealing_key()
}

fn keyring() -> Keyring {
    Keyring::new(OPENING.clone(), Vec::new(), None)
}

/// A workspace `slug` and the account that owns it.
pub(crate) async fn workspace(pool: &PgPool, slug: &str) -> (Uuid, Uuid) {
    let owner = Accounts::new(pool.clone())
        .make_super_admin(&format!("{slug}@acme.example"), HASH, false)
        .await
        .unwrap()
        .user
        .id;
    let workspace = Workspaces::new(pool.clone())
        .create(slug, slug, owner)
        .await
        .unwrap();
    (workspace.id, owner)
}

pub(crate) async fn anthropic(
    providers: &ModelProviders,
    workspace: Uuid,
    owner: Uuid,
) -> Provider {
    providers
        .create(
            key(),
            workspace,
            NewProvider {
                name: "Anthropic",
                kind: ProviderKind::AnthropicApiKey,
                base_url: None,
                credential: Some(&Secret::new("sk-ant-api03-secret")),
                models: &[],
                created_by: owner,
            },
        )
        .await
        .unwrap()
}

/// The defaults' settings, every role on `provider`'s Opus.
pub(crate) fn settings(provider: Uuid) -> ProfileSettings {
    ProfileSettings {
        budget: Budget {
            unit: Unit::Usd,
            per_ticket: Amount::Usd(Usd(10.0)),
            attempts: NonZeroU32::new(4).unwrap(),
            daily: Some(Amount::Usd(Usd(80.0))),
            per_milestone: None,
        },
        per_release: Some(Amount::Usd(Usd(5.0))),
        models: ModelRole::ALL
            .into_iter()
            .map(|role| {
                let choice = ModelChoice {
                    provider_id: provider,
                    model: "claude-opus-5-5".into(),
                };
                (role, choice)
            })
            .collect::<BTreeMap<_, _>>(),
    }
}

#[sqlx::test]
async fn shows_that_a_provider_has_a_credential_without_holding_it(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);

    let provider = anthropic(&providers, acme, owner).await;

    assert!(provider.has_credential);
    assert_eq!(provider.kind, ProviderKind::AnthropicApiKey);
}

#[sqlx::test]
async fn opens_the_credential_it_stored(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    let provider = anthropic(&providers, acme, owner).await;

    let credential = providers
        .credential(&keyring(), acme, provider.id)
        .await
        .unwrap();

    assert_eq!(
        credential.as_ref().map(|opened| opened.credential.expose()),
        Some("sk-ant-api03-secret")
    );
}

#[sqlx::test]
async fn opens_a_credential_with_the_kind_and_base_url_it_reads_alongside(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    let provider = internal(&providers, acme, owner).await;

    let opened = providers
        .credential(&keyring(), acme, provider.id)
        .await
        .unwrap()
        .unwrap();

    assert_eq!(opened.kind, ProviderKind::OpenaiCompatible);
    assert_eq!(opened.base_url, provider.base_url);
}

#[sqlx::test]
async fn keeps_the_credential_out_of_the_database_in_clear(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool.clone());
    anthropic(&providers, acme, owner).await;

    let found: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_providers WHERE position('secret'::bytea IN ciphertext) > 0",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(found, 0);
}

#[sqlx::test]
async fn does_not_open_a_credential_copied_to_another_workspace(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let (globex, other) = workspace(&pool, "globex").await;
    let providers = ModelProviders::new(pool.clone());
    let stolen = anthropic(&providers, acme, owner).await;
    let target = anthropic(&providers, globex, other).await;
    sqlx::query(
        "UPDATE model_providers AS t \
         SET encapsulated_key = s.encapsulated_key, ciphertext = s.ciphertext \
         FROM model_providers AS s WHERE s.id = $1 AND t.id = $2",
    )
    .bind(stolen.id)
    .bind(target.id)
    .execute(&pool)
    .await
    .unwrap();

    let opened = providers.credential(&keyring(), globex, target.id).await;

    assert!(
        matches!(
            opened,
            Err(ProviderError::Credential(CredentialError::Open))
        ),
        "{opened:?}"
    );
}

#[sqlx::test]
async fn refuses_a_second_provider_with_one_name(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    anthropic(&providers, acme, owner).await;

    let second = providers
        .create(
            key(),
            acme,
            NewProvider {
                name: "Anthropic",
                kind: ProviderKind::ClaudeSubscription,
                base_url: None,
                credential: Some(&Secret::new("sk-ant-oat01-secret")),
                models: &[],
                created_by: owner,
            },
        )
        .await;

    assert!(
        matches!(second, Err(ProviderError::NameTaken)),
        "{second:?}"
    );
}

#[sqlx::test]
async fn keeps_the_credential_a_change_leaves_out(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    let provider = anthropic(&providers, acme, owner).await;
    providers
        .update(
            key(),
            acme,
            provider.id,
            ProviderChange {
                name: Some("Anthropic (team)"),
                ..ProviderChange::default()
            },
        )
        .await
        .unwrap();

    let credential = providers
        .credential(&keyring(), acme, provider.id)
        .await
        .unwrap();

    assert_eq!(
        credential.as_ref().map(|opened| opened.credential.expose()),
        Some("sk-ant-api03-secret")
    );
}

const INTERNAL: &str = "https://llm.internal.example/v1";

/// An OpenAI-compatible provider at [`INTERNAL`] with a key.
async fn internal(providers: &ModelProviders, workspace: Uuid, owner: Uuid) -> Provider {
    providers
        .create(
            key(),
            workspace,
            NewProvider {
                name: "Internal",
                kind: ProviderKind::OpenaiCompatible,
                base_url: Some(INTERNAL),
                credential: Some(&Secret::new("sk-internal")),
                models: &[DeclaredModel {
                    model: "qwen3-coder".into(),
                    input_usd_per_mtok: None,
                    output_usd_per_mtok: None,
                }],
                created_by: owner,
            },
        )
        .await
        .unwrap()
}

#[sqlx::test]
async fn does_not_open_a_credential_left_on_a_new_base_url(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    let provider = internal(&providers, acme, owner).await;
    providers
        .update(
            key(),
            acme,
            provider.id,
            ProviderChange {
                base_url: Some("https://llm.internal.example/attacker/v1"),
                ..ProviderChange::default()
            },
        )
        .await
        .unwrap();

    let credential = providers.credential(&keyring(), acme, provider.id).await;

    assert!(
        matches!(
            credential,
            Err(ProviderError::Credential(CredentialError::Open))
        ),
        "{credential:?}"
    );
}

#[sqlx::test]
async fn opens_a_credential_sent_with_a_new_base_url(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    let provider = internal(&providers, acme, owner).await;
    providers
        .update(
            key(),
            acme,
            provider.id,
            ProviderChange {
                base_url: Some("https://llm.internal.example/v2"),
                credential: Some(&Secret::new("sk-internal-v2")),
                ..ProviderChange::default()
            },
        )
        .await
        .unwrap();

    let credential = providers
        .credential(&keyring(), acme, provider.id)
        .await
        .unwrap();

    assert_eq!(
        credential.as_ref().map(|opened| opened.credential.expose()),
        Some("sk-internal-v2")
    );
}

#[sqlx::test]
async fn seals_a_new_credential_for_the_base_url_it_keeps(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    let provider = internal(&providers, acme, owner).await;
    providers
        .update(
            key(),
            acme,
            provider.id,
            ProviderChange {
                credential: Some(&Secret::new("sk-internal-rotated")),
                ..ProviderChange::default()
            },
        )
        .await
        .unwrap();

    let credential = providers
        .credential(&keyring(), acme, provider.id)
        .await
        .unwrap();

    assert_eq!(
        credential.as_ref().map(|opened| opened.credential.expose()),
        Some("sk-internal-rotated")
    );
}

#[sqlx::test]
async fn keeps_the_declared_models_with_their_prices(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    let declared = [
        DeclaredModel {
            model: "qwen3-coder".into(),
            input_usd_per_mtok: Some(0.25),
            output_usd_per_mtok: Some(1.5),
        },
        DeclaredModel {
            model: "llama-5".into(),
            input_usd_per_mtok: None,
            output_usd_per_mtok: None,
        },
    ];

    let provider = providers
        .create(
            key(),
            acme,
            NewProvider {
                name: "Internal",
                kind: ProviderKind::OpenaiCompatible,
                base_url: Some("https://llm.internal.example/v1"),
                credential: None,
                models: &declared,
                created_by: owner,
            },
        )
        .await
        .unwrap();

    assert!(!provider.has_credential);
    assert_eq!(provider.models, [declared[1].clone(), declared[0].clone()]);
}

#[sqlx::test]
async fn refuses_to_delete_a_provider_the_defaults_use(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool.clone());
    let provider = anthropic(&providers, acme, owner).await;
    Profiles::new(pool)
        .set_defaults(acme, &settings(provider.id))
        .await
        .unwrap();

    let deleted = providers.delete(acme, provider.id).await;

    assert!(matches!(deleted, Err(ProviderError::InUse)), "{deleted:?}");
}

#[sqlx::test]
async fn deletes_a_workspace_whose_defaults_use_its_providers(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool.clone());
    let provider = anthropic(&providers, acme, owner).await;
    Profiles::new(pool.clone())
        .set_defaults(acme, &settings(provider.id))
        .await
        .unwrap();

    Workspaces::new(pool.clone())
        .delete(acme, Timestamp::now())
        .await
        .unwrap();

    let left = providers.providers(acme, WINDOW).await.unwrap();
    assert_eq!(left.total, 0);
}

/// The version of the migration before the one that seals credentials to a public key.
const BEFORE_PUBLIC_KEYS: i64 = 20_261_222_000_000;

/// A database migrated up to [`BEFORE_PUBLIC_KEYS`], holding the credentials of
/// [`legacy_vectors`] as the symmetric key sealed them, then migrated to the end.
async fn database_with_legacy_credentials(pool: &PgPool) {
    MIGRATOR.run_to(BEFORE_PUBLIC_KEYS, pool).await.unwrap();
    sqlx::query("INSERT INTO workspaces (id, slug, display_name) VALUES ($1, 'acme', 'Acme')")
        .bind(legacy_workspace())
        .execute(pool)
        .await
        .unwrap();
    for (vector, kind, name) in [
        (&legacy_vectors::ANTHROPIC, "anthropic_api_key", "Anthropic"),
        (&legacy_vectors::ENDPOINT, "openai_compatible", "Internal"),
    ] {
        let sealed = vector.sealed();
        sqlx::query(
            "INSERT INTO model_providers \
             (id, workspace_id, display_name, provider_kind, base_url, nonce, ciphertext) \
             VALUES ($1, $2, $3, $4, $5, $6, $7)",
        )
        .bind(provider_of(vector))
        .bind(legacy_workspace())
        .bind(name)
        .bind(kind)
        .bind(vector.base_url)
        .bind(sealed.nonce)
        .bind(sealed.ciphertext)
        .execute(pool)
        .await
        .unwrap();
    }
    MIGRATOR.run(pool).await.unwrap();
}

fn legacy_workspace() -> Uuid {
    Uuid::parse_str(legacy_vectors::WORKSPACE).unwrap()
}

fn provider_of(vector: &Vector) -> Uuid {
    Uuid::parse_str(vector.provider).unwrap()
}

fn with_legacy_key() -> Keyring {
    Keyring::new(OPENING.clone(), Vec::new(), Some(legacy_vectors::key()))
}

#[sqlx::test(migrations = false)]
async fn reseals_to_the_public_key_what_the_symmetric_key_sealed(pool: PgPool) {
    database_with_legacy_credentials(&pool).await;
    let providers = ModelProviders::new(pool.clone());

    let done = providers.reseal(&with_legacy_key()).await.unwrap();

    assert_eq!(
        done,
        Resealed {
            resealed: 2,
            unopened: Vec::new()
        }
    );
    let left: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM model_providers WHERE nonce IS NOT NULL OR recipient <> $1",
    )
    .bind(key().to_bytes())
    .fetch_one(&pool)
    .await
    .unwrap();
    assert_eq!(left, 0);
}

#[sqlx::test(migrations = false)]
async fn opens_without_the_symmetric_key_what_it_resealed(pool: PgPool) {
    database_with_legacy_credentials(&pool).await;
    let providers = ModelProviders::new(pool);
    providers.reseal(&with_legacy_key()).await.unwrap();

    for vector in [legacy_vectors::ANTHROPIC, legacy_vectors::ENDPOINT] {
        let credential = providers
            .credential(&keyring(), legacy_workspace(), provider_of(&vector))
            .await;

        assert_eq!(
            credential
                .unwrap()
                .as_ref()
                .map(|opened| opened.credential.expose()),
            Some(vector.credential),
            "provider {}",
            vector.provider
        );
    }
}

#[sqlx::test(migrations = false)]
async fn leaves_sealed_with_the_symmetric_key_what_it_cannot_open(pool: PgPool) {
    database_with_legacy_credentials(&pool).await;
    let providers = ModelProviders::new(pool.clone());

    let done = providers.reseal(&keyring()).await.unwrap();

    assert_eq!(done.resealed, 0);
    assert_eq!(
        done.unopened.iter().map(|u| u.error).collect::<Vec<_>>(),
        [CredentialError::NoKey, CredentialError::NoKey]
    );
}

#[sqlx::test]
async fn reseals_to_the_current_key_what_the_previous_one_sealed(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    let provider = anthropic(&providers, acme, owner).await;
    let current = OpeningKey::generate();
    let rotated = Keyring::new(current.clone(), vec![OPENING.clone()], None);
    providers.reseal(&rotated).await.unwrap();

    let credential = providers
        .credential(&Keyring::new(current, Vec::new(), None), acme, provider.id)
        .await
        .unwrap();

    assert_eq!(
        credential.as_ref().map(|opened| opened.credential.expose()),
        Some("sk-ant-api03-secret")
    );
}

#[sqlx::test]
async fn leaves_alone_what_the_current_key_sealed(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let providers = ModelProviders::new(pool);
    anthropic(&providers, acme, owner).await;

    let done = providers.reseal(&keyring()).await.unwrap();

    assert_eq!(done, Resealed::default());
}

#[sqlx::test(migrations = false)]
async fn seals_to_the_public_key_a_credential_that_replaces_one_the_symmetric_key_sealed(
    pool: PgPool,
) {
    database_with_legacy_credentials(&pool).await;
    let providers = ModelProviders::new(pool);

    let changed = providers
        .update(
            key(),
            legacy_workspace(),
            provider_of(&legacy_vectors::ANTHROPIC),
            ProviderChange {
                credential: Some(&Secret::new("sk-ant-api03-new")),
                ..ProviderChange::default()
            },
        )
        .await
        .unwrap();

    assert!(changed.is_some());
    let credential = providers
        .credential(
            &keyring(),
            legacy_workspace(),
            provider_of(&legacy_vectors::ANTHROPIC),
        )
        .await
        .unwrap();
    assert_eq!(
        credential.as_ref().map(|opened| opened.credential.expose()),
        Some("sk-ant-api03-new")
    );
}
