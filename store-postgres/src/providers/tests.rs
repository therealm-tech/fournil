use std::collections::BTreeMap;
use std::num::NonZeroU32;

use domain::budget::{Amount, Unit};
use domain::run::Usd;
use sqlx::PgPool;

use super::*;
use crate::accounts::Accounts;
use crate::profiles::{Budget, ModelChoice, ModelRole, ProfileSettings, Profiles};
use crate::workspaces::Workspaces;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

fn key() -> CredentialKey {
    CredentialKey::derive(&[7; 32]).unwrap()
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
            &key(),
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
        .credential(&key(), acme, provider.id)
        .await
        .unwrap();

    assert_eq!(
        credential.as_ref().map(Secret::expose),
        Some("sk-ant-api03-secret")
    );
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
        "UPDATE model_providers AS t SET nonce = s.nonce, ciphertext = s.ciphertext \
         FROM model_providers AS s WHERE s.id = $1 AND t.id = $2",
    )
    .bind(stolen.id)
    .bind(target.id)
    .execute(&pool)
    .await
    .unwrap();

    let opened = providers.credential(&key(), globex, target.id).await;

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
            &key(),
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
            &key(),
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
        .credential(&key(), acme, provider.id)
        .await
        .unwrap();

    assert_eq!(
        credential.as_ref().map(Secret::expose),
        Some("sk-ant-api03-secret")
    );
}

const INTERNAL: &str = "https://llm.internal.example/v1";

/// An OpenAI-compatible provider at [`INTERNAL`] with a key.
async fn internal(providers: &ModelProviders, workspace: Uuid, owner: Uuid) -> Provider {
    providers
        .create(
            &key(),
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
            &key(),
            acme,
            provider.id,
            ProviderChange {
                base_url: Some("https://llm.internal.example/attacker/v1"),
                ..ProviderChange::default()
            },
        )
        .await
        .unwrap();

    let credential = providers.credential(&key(), acme, provider.id).await;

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
            &key(),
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
        .credential(&key(), acme, provider.id)
        .await
        .unwrap();

    assert_eq!(
        credential.as_ref().map(Secret::expose),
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
            &key(),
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
        .credential(&key(), acme, provider.id)
        .await
        .unwrap();

    assert_eq!(
        credential.as_ref().map(Secret::expose),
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
            &key(),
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
