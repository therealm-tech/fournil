use domain::repo::RepoRef;
use domain::repository::Usage;
use jiff::{SignedDuration, Timestamp};
use sqlx::PgPool;

use super::*;
use crate::accounts::Accounts;
use crate::repositories::Repositories;
use crate::testing::attach;
use crate::workspaces::Workspaces;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";

fn at(hour: i64) -> Timestamp {
    "2026-12-20T00:00:00Z".parse::<Timestamp>().unwrap() + SignedDuration::from_hours(hour)
}

/// A workspace that held `acme/blog` from 1h to 2h, and holds `acme/shop` since 3h.
async fn acme(pool: &PgPool) -> (Workspaces, Uuid) {
    let owner = Accounts::new(pool.clone())
        .make_super_admin("root@fournil.example", HASH, false)
        .await
        .unwrap()
        .user
        .id;
    let workspaces = Workspaces::new(pool.clone());
    let acme = workspaces
        .create("acme", "Acme", owner, &[])
        .await
        .unwrap()
        .id;
    attach(
        pool,
        acme,
        &RepoRef::new("github.com", "acme/blog"),
        Usage::Managed,
        at(1),
    )
    .await;
    Repositories::new(pool.clone())
        .detach(acme, &RepoRef::new("github.com", "acme/blog"), at(2))
        .await
        .unwrap();
    attach(
        pool,
        acme,
        &RepoRef::new("github.com", "acme/shop"),
        Usage::Managed,
        at(3),
    )
    .await;
    (workspaces, acme)
}

fn stays(purges: &[Purge]) -> Vec<(&str, Timestamp, Timestamp)> {
    purges
        .iter()
        .map(|p| (p.path.as_str(), p.attached_at, p.detached_at))
        .collect()
}

#[sqlx::test]
async fn deleting_a_workspace_leaves_a_purge_per_stay_of_its_repositories(pool: PgPool) {
    let (workspaces, acme) = acme(&pool).await;

    workspaces.delete(acme, at(5)).await.unwrap();

    let pending = Purges::new(pool).pending().await.unwrap();
    assert_eq!(
        stays(&pending),
        [("acme/blog", at(1), at(2)), ("acme/shop", at(3), at(5))]
    );
    assert!(pending.iter().all(|p| p.workspace_id == acme));
}

#[sqlx::test]
async fn a_purge_done_is_no_longer_pending(pool: PgPool) {
    let (workspaces, acme) = acme(&pool).await;
    workspaces.delete(acme, at(5)).await.unwrap();
    let purges = Purges::new(pool);
    let first = purges.pending().await.unwrap()[0].id;

    purges.done(first, at(6)).await.unwrap();

    assert_eq!(
        stays(&purges.pending().await.unwrap()),
        [("acme/shop", at(3), at(5))]
    );
}

#[sqlx::test]
async fn marking_a_purge_done_twice_changes_nothing(pool: PgPool) {
    let (workspaces, acme) = acme(&pool).await;
    workspaces.delete(acme, at(5)).await.unwrap();
    let purges = Purges::new(pool);
    let first = purges.pending().await.unwrap()[0].id;
    purges.done(first, at(6)).await.unwrap();

    let again = purges.done(first, at(7)).await;

    assert!(again.is_ok());
    assert_eq!(purges.pending().await.unwrap().len(), 1);
}

#[sqlx::test]
async fn a_workspace_still_standing_leaves_no_purge(pool: PgPool) {
    acme(&pool).await;

    let pending = Purges::new(pool).pending().await;

    assert_eq!(pending.unwrap(), []);
}
