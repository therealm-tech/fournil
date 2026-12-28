use domain::config::Component;
use domain::observation::RepositoryObservation;
use domain::repo::RepoRef;
use domain::repository::Usage;
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use store_postgres::testing::{as_component, attach, keep_pass};
use tokio::sync::watch;

use super::*;
use crate::testing::workspace;

/// The lease of a lock held until the sender says otherwise.
fn held() -> (watch::Sender<bool>, Lease) {
    let (sender, receiver) = watch::channel(true);
    (sender, Lease::from(receiver))
}

/// A feed that counts a pass as soon as the last tick ended.
async fn started(snapshots: &Snapshots) -> Feed {
    let (lock, lease) = held();
    // Dropped, it would read as a lock released.
    std::mem::forget(lock);
    let mut feed = Feed::start(snapshots.clone(), lease).await;
    feed.settle = Duration::ZERO;
    feed
}

/// A feed that already gave a pass.
async fn fed(pool: &PgPool, snapshots: &Snapshots) -> Feed {
    let mut feed = started(snapshots).await;
    let pass = pass(snapshots).await;
    keep_pass(pool, snapshots, &pass).await;
    assert_eq!(feed.next().await.unwrap(), [pass]);
    feed
}

/// The snapshots of a database whose workspace manages `acme/shop` and `acme/billing`.
async fn snapshots(pool: &PgPool) -> Snapshots {
    let acme = workspace(pool, "acme").await.id;
    for repo in [shop(), billing()] {
        attach(pool, acme, &repo, Usage::Managed, Timestamp::now()).await;
    }
    Snapshots::new(as_component(pool, Component::Scheduler).await)
}

fn shop() -> RepoRef {
    RepoRef::new("github.com", "acme/shop")
}

fn billing() -> RepoRef {
    RepoRef::new("github.com", "acme/billing")
}

/// What a pass that starts now reads.
async fn pass(snapshots: &Snapshots) -> Snapshot {
    let mut pass = Snapshot::empty(snapshots.now().await.unwrap());
    pass.repositories.push(RepositoryObservation {
        repo: shop(),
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
    let mut feed = fed(&pool, &snapshots).await;
    feed.acted().await;
    let pass = pass(&snapshots).await;
    keep_pass(&pool, &snapshots, &pass).await;

    let fresh = feed.next().await.unwrap();

    assert_eq!(fresh, [pass]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_out_a_pass_that_started_before_the_last_tick_ended(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut feed = fed(&pool, &snapshots).await;
    let pass = pass(&snapshots).await;
    feed.acted().await;
    keep_pass(&pool, &snapshots, &pass).await;

    let fresh = feed.next().await.unwrap();

    assert_eq!(repositories(&fresh), 0);
}

/// Another puller reads it, whose passes overlap the ticks on those of the first.
#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_a_pass_on_another_repository_that_started_before_the_last_tick_ended(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut feed = fed(&pool, &snapshots).await;
    let mut other = pass(&snapshots).await;
    other.repositories[0].repo = billing();
    feed.acted().await;
    keep_pass(&pool, &snapshots, &other).await;

    let fresh = feed.next().await.unwrap();

    assert_eq!(repositories(&fresh), 1);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_a_pass_that_started_before_a_tick_on_none(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut feed = started(&snapshots).await;
    let pass = pass(&snapshots).await;
    feed.next().await.unwrap();
    feed.acted().await;
    keep_pass(&pool, &snapshots, &pass).await;

    let fresh = feed.next().await.unwrap();

    assert_eq!(fresh, [pass]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_out_a_pass_too_close_to_the_last_tick(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut feed = fed(&pool, &snapshots).await;
    feed.settle = SETTLE;
    feed.acted().await;
    keep_pass(&pool, &snapshots, &pass(&snapshots).await).await;

    let fresh = feed.next().await.unwrap();

    assert_eq!(repositories(&fresh), 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_out_a_pass_from_before_the_scheduler_started(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    keep_pass(&pool, &snapshots, &pass(&snapshots).await).await;
    let mut feed = started(&snapshots).await;

    let fresh = feed.next().await.unwrap();

    assert_eq!(repositories(&fresh), 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_out_a_pass_kept_while_the_lock_was_lost(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let (lock, lease) = held();
    let mut feed = Feed::start(snapshots.clone(), lease).await;
    lock.send_replace(false);
    keep_pass(&pool, &snapshots, &pass(&snapshots).await).await;
    lock.send_replace(true);

    let fresh = feed.next().await.unwrap();

    assert_eq!(repositories(&fresh), 0);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn takes_passes_again_after_the_clock_is_set_back(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut feed = started(&snapshots).await;
    let hour = Duration::from_secs(3600);
    feed.start = Some(snapshots.now().await.unwrap() + hour);
    feed.next().await.unwrap();
    let pass = pass(&snapshots).await;
    keep_pass(&pool, &snapshots, &pass).await;

    let fresh = feed.next().await.unwrap();

    assert_eq!(fresh, [pass]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_a_pass_once_though_the_clock_is_set_back(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut feed = fed(&pool, &snapshots).await;
    feed.seen = BTreeMap::from([(shop(), Timestamp::UNIX_EPOCH)]);

    let fresh = feed.next().await.unwrap();

    assert_eq!(repositories(&fresh), 0);
}

#[tokio::test]
async fn gives_nothing_when_the_database_does_not_answer() {
    let snapshots = Snapshots::new(store_postgres::testing::unreachable());
    let mut feed = started(&snapshots).await;

    let fresh = feed.next().await;

    assert!(fresh.is_err(), "{fresh:?}");
}

/// A pass that takes longer than the interval has ticks on none run while it reads.
#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn acts_on_the_passes_of_a_puller_slower_than_the_interval(pool: PgPool) {
    let snapshots = snapshots(&pool).await;
    let mut wakeups = snapshots.wakeups().await.unwrap();
    let mut feed = started(&snapshots).await;
    let interval = Duration::from_millis(300);
    let shutdown = CancellationToken::new();
    let (_lock, lease) = held();
    let mut pulling = lease.clone();
    let (kept, acted) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let pulls = reconcile(
        &shutdown,
        async || pulling.held().await,
        async || {
            let pass = pass(&snapshots).await;
            tokio::time::sleep(interval * 2).await;
            keep_pass(&pool, &snapshots, &pass).await;
            kept.fetch_add(1, Ordering::SeqCst);
        },
        async || tokio::time::sleep(interval).await,
    );
    let ticks = schedule(
        &mut feed,
        &mut wakeups,
        interval,
        &shutdown,
        lease,
        async || tokio::time::sleep(Duration::from_millis(20)).await,
        async |snapshot: &Snapshot| {
            acted.fetch_add(snapshot.repositories.len(), Ordering::SeqCst);
        },
    );
    let stop = async {
        tokio::time::sleep(interval * 15).await;
        shutdown.cancel();
    };

    tokio::join!(pulls, ticks, stop);

    let (kept, acted) = (kept.into_inner(), acted.into_inner());
    assert!(kept >= 3 && acted * 2 >= kept, "{acted} of {kept} passes");
}
