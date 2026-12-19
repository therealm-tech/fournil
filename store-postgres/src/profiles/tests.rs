use domain::budget::Tokens;
use sqlx::PgPool;

use super::*;
use crate::providers::ModelProviders;
use crate::providers::tests::{anthropic, settings, workspace};

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

/// A token budget on the author's model alone.
fn author_only(provider: Uuid) -> ProfileSettings {
    ProfileSettings {
        budget: Budget {
            unit: Unit::Tokens,
            per_ticket: Amount::Tokens(Tokens(2_000_000)),
            attempts: NonZeroU32::new(2).unwrap(),
            daily: None,
            per_milestone: Some(Amount::Tokens(Tokens(20_000_000))),
        },
        per_release: None,
        models: BTreeMap::from([(
            ModelRole::Author,
            ModelChoice {
                provider_id: provider,
                model: "claude-fable-5-2".into(),
            },
        )]),
    }
}

#[sqlx::test]
async fn keeps_one_defaults_row_per_workspace(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let provider = anthropic(&ModelProviders::new(pool.clone()), acme, owner).await;
    let profiles = Profiles::new(pool.clone());
    let mut changed = settings(provider.id);
    changed.budget.per_ticket = Amount::Usd(Usd(12.5));
    profiles
        .set_defaults(acme, &settings(provider.id))
        .await
        .unwrap();

    profiles.set_defaults(acme, &changed).await.unwrap();

    let rows: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM profiles WHERE workspace_id = $1 AND profile_name IS NULL",
    )
    .bind(acme)
    .fetch_one(&pool)
    .await
    .unwrap();
    let defaults = profiles.defaults(acme).await.unwrap().unwrap();
    assert_eq!(rows, 1);
    assert_eq!(defaults.settings, changed);
}

#[sqlx::test]
async fn has_no_defaults_until_they_are_set(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;

    let defaults = Profiles::new(pool).defaults(acme).await.unwrap();

    assert_eq!(defaults, None);
}

#[sqlx::test]
async fn reads_back_a_profile_in_tokens(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let provider = anthropic(&ModelProviders::new(pool.clone()), acme, owner).await;
    let profiles = Profiles::new(pool);
    profiles
        .create(acme, "careful", &author_only(provider.id))
        .await
        .unwrap();

    let profile = profiles.profile(acme, "careful").await.unwrap().unwrap();

    assert_eq!(profile.name.as_deref(), Some("careful"));
    assert_eq!(profile.settings, author_only(provider.id));
}

#[sqlx::test]
async fn lists_the_profiles_without_the_defaults(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let provider = anthropic(&ModelProviders::new(pool.clone()), acme, owner).await;
    let profiles = Profiles::new(pool);
    profiles
        .set_defaults(acme, &settings(provider.id))
        .await
        .unwrap();
    for name in ["quick", "careful"] {
        profiles
            .create(acme, name, &author_only(provider.id))
            .await
            .unwrap();
    }

    let page = profiles.profiles(acme, WINDOW).await.unwrap();

    let names: Vec<_> = page.items.iter().map(|p| p.name.as_deref()).collect();
    assert_eq!(names, [Some("careful"), Some("quick")]);
    assert_eq!(page.total, 2);
}

#[sqlx::test]
async fn refuses_a_second_profile_with_one_name(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let provider = anthropic(&ModelProviders::new(pool.clone()), acme, owner).await;
    let profiles = Profiles::new(pool);
    profiles
        .create(acme, "careful", &author_only(provider.id))
        .await
        .unwrap();

    let second = profiles
        .create(acme, "careful", &author_only(provider.id))
        .await;

    assert!(matches!(second, Err(ProfileError::NameTaken)), "{second:?}");
}

#[sqlx::test]
async fn refuses_a_model_of_another_workspaces_provider(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    let (globex, other) = workspace(&pool, "globex").await;
    let theirs = anthropic(&ModelProviders::new(pool.clone()), globex, other).await;

    let created = Profiles::new(pool)
        .create(acme, "careful", &author_only(theirs.id))
        .await;

    assert!(
        matches!(created, Err(ProfileError::UnknownProvider)),
        "{created:?}"
    );
}

#[sqlx::test]
async fn replaces_the_models_a_profile_had(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let provider = anthropic(&ModelProviders::new(pool.clone()), acme, owner).await;
    let profiles = Profiles::new(pool);
    let mut all = settings(provider.id);
    all.per_release = None;
    all.models.remove(&ModelRole::Releaser);
    profiles.create(acme, "careful", &all).await.unwrap();

    let replaced = profiles
        .replace(acme, "careful", &author_only(provider.id))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(replaced.settings, author_only(provider.id));
}
