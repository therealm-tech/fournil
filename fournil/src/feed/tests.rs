use domain::config::Component;
use domain::observation::RepositoryObservation;
use domain::repo::RepoRef;
use sqlx::PgPool;
use store_postgres::testing::as_component;

use super::*;

/// The snapshots of a database whose workspace holds `acme/shop`.
async fn snapshots(pool: &PgPool) -> Snapshots {
    sqlx::raw_sql(
        "INSERT INTO workspaces (id, slug, display_name) \
         VALUES (gen_random_uuid(), 'acme', 'Acme'); \
         INSERT INTO workspace_repositories (id, workspace_id, forge, repository_path) \
         SELECT gen_random_uuid(), id, 'github', 'acme/shop' FROM workspaces",
    )
    .execute(pool)
    .await
    .unwrap();
    Snapshots::new(as_component(pool, Component::Scheduler).await)
}

/// What a pass that starts now reads.
async fn pass(snapshots: &Snapshots) -> Snapshot {
    let mut pass = Snapshot::empty(snapshots.now().await.unwrap());
    pass.repositories.push(RepositoryObservation {
        repo: RepoRef::new("github", "acme/shop"),
        tickets: vec![],
        unreadable: vec![],
    });
    pass
}

fn repositories(passes: &[Snapshot]) -> usize {
    passes.iter().map(|pass| pass.repositories.len()).sum()
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_a_pass_that_started_after_the_last_tick(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut feed = Feed::new(snapshots.clone());
    feed.acted().await;
    let pass = pass(&snapshots).await;
    snapshots.keep(&pass).await.unwrap();

    let fresh = feed.next().await.unwrap();

    assert_eq!(fresh, [pass]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_out_a_pass_that_started_before_the_last_tick_ended(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut feed = Feed::new(snapshots.clone());
    let pass = pass(&snapshots).await;
    feed.acted().await;
    snapshots.keep(&pass).await.unwrap();

    let fresh = feed.next().await.unwrap();

    assert_eq!(repositories(&fresh), 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_out_a_pass_from_before_the_scheduler_started(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let pass = pass(&snapshots).await;
    snapshots.keep(&pass).await.unwrap();
    let mut feed = Feed::new(snapshots);

    let fresh = feed.next().await.unwrap();

    assert_eq!(repositories(&fresh), 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_an_empty_pass_when_none_is_new(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut feed = Feed::new(snapshots.clone());
    let pass = pass(&snapshots).await;
    snapshots.keep(&pass).await.unwrap();
    feed.acted().await;

    let fresh = feed.next().await.unwrap();

    assert_eq!(fresh.len(), 1);
    assert_eq!(repositories(&fresh), 0);
}

#[tokio::test]
async fn gives_nothing_when_the_database_does_not_answer() {
    let mut feed = Feed::new(Snapshots::new(store_postgres::testing::unreachable()));

    let fresh = feed.next().await;

    assert!(fresh.is_err(), "{fresh:?}");
}
