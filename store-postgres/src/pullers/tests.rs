use domain::config::Component;
use domain::observation::{RepositoryObservation, Snapshot};
use domain::repository::Usage;
use jiff::Timestamp;

use super::*;
use crate::repositories::Repositories;
use crate::snapshots::Snapshots;
use crate::testing::{as_component, attach};

fn repo(name: &str) -> RepoRef {
    RepoRef::new("github.com", &format!("acme/{name}"))
}

fn at(minute: i64) -> Timestamp {
    "2026-12-20T00:00:00Z".parse::<Timestamp>().unwrap() + jiff::SignedDuration::from_mins(minute)
}

async fn workspace(pool: &PgPool, name: &str) -> Uuid {
    sqlx::query_scalar(
        "INSERT INTO workspaces (id, slug, display_name, sensitive_paths) VALUES ($1, $2, $2, '{}') RETURNING id",
    )
    .bind(Uuid::now_v7())
    .bind(name)
    .fetch_one(pool)
    .await
    .unwrap()
}

/// A workspace per name, each managing the repository of that name.
async fn workspaces(pool: &PgPool, names: &[&str]) -> BTreeSet<Uuid> {
    let mut ids = BTreeSet::new();
    for name in names {
        let id = workspace(pool, name).await;
        attach(pool, id, &repo(name), Usage::Managed, at(0)).await;
        ids.insert(id);
    }
    ids
}

/// A puller, as its role reaches the database.
async fn puller(pool: &PgPool) -> Share {
    Share::new(as_component(pool, Component::Puller).await)
}

/// Has `puller` silent for longer than the others wait.
async fn silence(pool: &PgPool, puller: &Share) {
    sqlx::query("UPDATE pullers SET seen_at = seen_at - interval '1 hour' WHERE id = $1")
        .bind(puller.id)
        .execute(pool)
        .await
        .unwrap();
}

/// Keeps a pass of `puller` over the repositories of `names`, and says whether it was taken.
async fn keep(puller: &Share, names: &[&str]) -> bool {
    let mut pass = Snapshot::empty(at(5));
    pass.repositories = names
        .iter()
        .map(|name| RepositoryObservation {
            repo: repo(name),
            tickets: vec![],
            unreadable: vec![],
        })
        .collect();
    let snapshots = Snapshots::new(puller.pool.clone());
    snapshots.keep(puller, &pass).await.unwrap()
}

async fn stored(pool: &PgPool) -> Vec<String> {
    sqlx::query_scalar("SELECT repository_path FROM repository_snapshots ORDER BY 1")
        .fetch_all(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn gives_a_lone_puller_every_workspace(pool: PgPool) {
    let all = workspaces(&pool, &["a", "b"]).await;

    let mine = puller(&pool).await.take().await.unwrap();

    assert_eq!(mine, all);
}

#[sqlx::test]
async fn leaves_out_a_workspace_that_manages_no_repository(pool: PgPool) {
    workspace(&pool, "empty").await;
    let reader = workspace(&pool, "reader").await;
    attach(&pool, reader, &repo("docs"), Usage::Context, at(0)).await;

    let mine = puller(&pool).await.take().await.unwrap();

    assert_eq!(mine, BTreeSet::new());
}

#[sqlx::test]
async fn has_each_workspace_pulled_by_one_of_two_pullers(pool: PgPool) {
    let all = workspaces(&pool, &["a", "b", "c", "d"]).await;
    let (first, second) = (puller(&pool).await, puller(&pool).await);
    first.take().await.unwrap();
    second.take().await.unwrap();

    let of_first = first.take().await.unwrap();
    let of_second = second.take().await.unwrap();

    assert_eq!((of_first.len(), of_second.len()), (2, 2));
    assert_eq!(&of_first | &of_second, all);
}

#[sqlx::test]
async fn never_gives_two_pullers_the_same_workspace_when_they_start_together(pool: PgPool) {
    workspaces(&pool, &["a", "b", "c", "d", "e"]).await;
    let (first, second) = (puller(&pool).await, puller(&pool).await);

    let (of_first, of_second) = tokio::join!(first.take(), second.take());

    assert_eq!(&of_first.unwrap() & &of_second.unwrap(), BTreeSet::new());
}

#[sqlx::test]
async fn keeps_the_workspaces_of_a_puller_that_shows_it_is_alive(pool: PgPool) {
    workspaces(&pool, &["a"]).await;
    let (first, second) = (puller(&pool).await, puller(&pool).await);
    first.take().await.unwrap();
    silence(&pool, &first).await;
    first.renew().await.unwrap();

    let of_second = second.take().await.unwrap();

    assert_eq!(of_second, BTreeSet::new());
}

#[sqlx::test]
async fn takes_the_workspaces_of_a_puller_gone_silent(pool: PgPool) {
    let all = workspaces(&pool, &["a", "b"]).await;
    let (first, second) = (puller(&pool).await, puller(&pool).await);
    first.take().await.unwrap();
    silence(&pool, &first).await;

    let of_second = second.take().await.unwrap();

    assert_eq!(of_second, all);
}

#[sqlx::test]
async fn takes_at_once_the_workspaces_of_a_puller_that_left(pool: PgPool) {
    let all = workspaces(&pool, &["a", "b"]).await;
    let (first, second) = (puller(&pool).await, puller(&pool).await);
    first.take().await.unwrap();
    first.leave().await.unwrap();

    let of_second = second.take().await.unwrap();

    assert_eq!(of_second, all);
}

#[sqlx::test]
async fn keeps_nothing_of_a_puller_taken_for_dead(pool: PgPool) {
    workspaces(&pool, &["a"]).await;
    let (first, second) = (puller(&pool).await, puller(&pool).await);
    first.take().await.unwrap();
    silence(&pool, &first).await;
    second.take().await.unwrap();

    let kept = keep(&first, &["a"]).await;

    assert!(!kept);
    assert_eq!(stored(&pool).await, Vec::<String>::new());
}

#[sqlx::test]
async fn leaves_out_of_a_pass_the_repository_of_another_puller(pool: PgPool) {
    let (first, second) = (puller(&pool).await, puller(&pool).await);
    workspaces(&pool, &["a"]).await;
    first.take().await.unwrap();
    second.renew().await.unwrap();
    workspaces(&pool, &["b"]).await;
    second.take().await.unwrap();

    keep(&first, &["a", "b"]).await;

    assert_eq!(stored(&pool).await, ["acme/a"]);
}

#[sqlx::test]
async fn keeps_what_another_puller_read(pool: PgPool) {
    workspaces(&pool, &["a", "b"]).await;
    let (first, second) = (puller(&pool).await, puller(&pool).await);
    for share in [&first, &second, &first, &second] {
        share.take().await.unwrap();
    }

    for share in [&first, &second] {
        keep(share, &["a", "b"]).await;
    }

    assert_eq!(stored(&pool).await, ["acme/a", "acme/b"]);
}

#[sqlx::test]
async fn forgets_what_was_kept_of_a_detached_repository(pool: PgPool) {
    let all = workspaces(&pool, &["a", "b"]).await;
    let share = puller(&pool).await;
    share.take().await.unwrap();
    keep(&share, &["a", "b"]).await;
    let first = *all.first().unwrap();
    let repositories = Repositories::new(pool.clone());
    repositories.detach(first, &repo("a"), at(6)).await.unwrap();

    share.take().await.unwrap();

    assert_eq!(stored(&pool).await, ["acme/b"]);
}

#[sqlx::test]
async fn frees_a_workspace_once_it_is_deleted(pool: PgPool) {
    workspaces(&pool, &["a"]).await;
    let share = puller(&pool).await;
    share.take().await.unwrap();

    sqlx::query("DELETE FROM workspaces")
        .execute(&pool)
        .await
        .unwrap();

    let leases: i64 = sqlx::query_scalar("SELECT count(*) FROM puller_workspaces")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(leases, 0);
}

#[test]
fn shares_what_does_not_divide_in_the_order_of_the_ids() {
    let alive = [1, 2, 3].map(Uuid::from_u128);
    let workspaces = [10, 11, 12, 13].map(Uuid::from_u128);

    let parts = alive.map(|id| change(id, &alive, &workspaces, &BTreeMap::new()).take.len());

    assert_eq!(parts, [2, 1, 1]);
}

#[test]
fn gives_up_only_what_exceeds_its_part() {
    let alive = [1, 2].map(Uuid::from_u128);
    let workspaces = [10, 11, 12].map(Uuid::from_u128);
    let leases = workspaces.into_iter().map(|w| (w, alive[1])).collect();

    let change = change(alive[1], &alive, &workspaces, &leases);

    assert_eq!((change.give_up.len(), change.take.len()), (2, 0));
}
