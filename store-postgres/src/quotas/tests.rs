use super::*;
use crate::providers::tests::workspace;

const WINDOW: Window = Window {
    limit: 50,
    offset: 0,
};

fn runs(count: u32) -> QuotaException {
    QuotaException {
        concurrent_runs: NonZeroU32::new(count),
        run_minutes: None,
    }
}

async fn created_by(pool: &PgPool, slug: &str, user: Uuid) -> Uuid {
    let workspaces = crate::workspaces::Workspaces::new(pool.clone());
    let created = workspaces.create(slug, slug, user, &[]).await.unwrap();
    created.id
}

#[sqlx::test]
async fn counts_two_workspaces_of_one_creator_in_the_same_quota(pool: PgPool) {
    let (acme, ada) = workspace(&pool, "acme").await;
    let second = created_by(&pool, "acme-two", ada).await;
    let quotas = Quotas::new(pool);
    quotas.set_exception(ada, runs(2)).await.unwrap();

    let of = [
        quotas.of_workspace(acme).await.unwrap(),
        quotas.of_workspace(second).await.unwrap(),
    ];

    let shared = Quota {
        holder: ada,
        concurrent_runs: NonZeroU32::new(2),
    };
    assert_eq!(of, [shared; 2]);
}

#[sqlx::test]
async fn counts_a_workspace_whose_creator_is_gone_in_a_quota_of_its_own(pool: PgPool) {
    let (acme, _) = workspace(&pool, "acme").await;
    sqlx::query("UPDATE workspaces SET created_by = NULL")
        .execute(&pool)
        .await
        .unwrap();

    let quota = Quotas::new(pool).of_workspace(acme).await.unwrap();

    assert_eq!(quota.holder, acme);
}

#[sqlx::test]
async fn replaces_the_whole_exception_of_a_user(pool: PgPool) {
    let (_, ada) = workspace(&pool, "acme").await;
    let quotas = Quotas::new(pool);
    quotas.set_exception(ada, runs(2)).await.unwrap();
    let longer = QuotaException {
        concurrent_runs: None,
        run_minutes: NonZeroU32::new(90),
    };

    quotas.set_exception(ada, longer).await.unwrap();

    let page = quotas.exceptions(WINDOW).await.unwrap();
    assert_eq!(page.items, [(ada, longer)]);
}

#[sqlx::test]
async fn sets_no_exception_for_a_user_who_does_not_exist(pool: PgPool) {
    let set = Quotas::new(pool)
        .set_exception(Uuid::from_u128(1), runs(2))
        .await
        .unwrap();

    assert!(!set);
}

#[sqlx::test]
async fn puts_a_user_back_under_the_quotas_of_the_instance(pool: PgPool) {
    let (acme, ada) = workspace(&pool, "acme").await;
    let quotas = Quotas::new(pool);
    quotas.set_exception(ada, runs(2)).await.unwrap();

    quotas.delete_exception(ada).await.unwrap();

    let quota = quotas.of_workspace(acme).await.unwrap();
    assert_eq!(quota.concurrent_runs, None);
}
