use domain::run::Usd;
use sqlx::PgPool;

use super::*;
use crate::budgets::{BudgetSettings, Budgets};
use crate::providers::ModelProviders;
use crate::providers::tests::{anthropic, settings, workspace};

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

/// The author's model alone, with no budget.
fn author_only(provider: Uuid) -> ProfileSettings {
    ProfileSettings {
        attempts: NonZeroU32::new(2).unwrap(),
        budget_id: None,
        models: BTreeMap::from([(
            ModelRole::Author,
            ModelChoice {
                provider_id: provider,
                model: "claude-fable-5-2".into(),
            },
        )]),
    }
}

async fn small(pool: &PgPool, workspace: Uuid) -> Budget {
    let settings = BudgetSettings {
        name: "small",
        per_ticket: Some(Usd(3.0)),
        daily: Some(Usd(20.0)),
    };
    let created = Budgets::new(pool.clone()).create(workspace, settings).await;
    created.unwrap().budget
}

#[sqlx::test]
async fn keeps_one_defaults_row_per_workspace(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let provider = anthropic(&ModelProviders::new(pool.clone()), acme, owner).await;
    let profiles = Profiles::new(pool.clone());
    let mut changed = settings(provider.id);
    changed.attempts = NonZeroU32::new(7).unwrap();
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
async fn reads_back_a_profile_without_a_budget(pool: PgPool) {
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
    assert_eq!(profile.budget, None);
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
async fn reads_a_profile_with_the_budget_it_picks(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let provider = anthropic(&ModelProviders::new(pool.clone()), acme, owner).await;
    let small = small(&pool, acme).await;
    let picking = ProfileSettings {
        budget_id: Some(small.id),
        ..author_only(provider.id)
    };

    let profile = Profiles::new(pool)
        .create(acme, "careful", &picking)
        .await
        .unwrap();

    assert_eq!(profile.budget, Some(small));
}

#[sqlx::test]
async fn refuses_a_budget_of_another_workspace(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let (globex, _) = workspace(&pool, "globex").await;
    let provider = anthropic(&ModelProviders::new(pool.clone()), acme, owner).await;
    let theirs = ProfileSettings {
        budget_id: Some(small(&pool, globex).await.id),
        ..author_only(provider.id)
    };

    let created = Profiles::new(pool).create(acme, "careful", &theirs).await;

    assert!(
        matches!(created, Err(ProfileError::UnknownBudget)),
        "{created:?}"
    );
}

#[sqlx::test]
async fn gives_a_profile_that_says_nothing_of_its_attempts_four(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;

    let attempts: i32 = sqlx::query_scalar(
        "INSERT INTO profiles (id, workspace_id, profile_name) \
         VALUES ($1, $2, 'careful') RETURNING attempts",
    )
    .bind(Uuid::now_v7())
    .bind(acme)
    .fetch_one(&pool)
    .await
    .unwrap();

    assert_eq!(attempts, super::attempts(domain::budget::DEFAULT_ATTEMPTS));
}

#[sqlx::test]
async fn replaces_the_models_a_profile_had(pool: PgPool) {
    let (acme, owner) = workspace(&pool, "acme").await;
    let provider = anthropic(&ModelProviders::new(pool.clone()), acme, owner).await;
    let profiles = Profiles::new(pool);
    let all = settings(provider.id);
    profiles.create(acme, "careful", &all).await.unwrap();

    let replaced = profiles
        .replace(acme, "careful", &author_only(provider.id))
        .await
        .unwrap()
        .unwrap();

    assert_eq!(replaced.settings, author_only(provider.id));
}
