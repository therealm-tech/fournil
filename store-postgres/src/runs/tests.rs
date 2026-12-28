use domain::config::Component;
use domain::ports::runner::Runs as _;
use sqlx::PgPool;

use super::*;
use crate::testing::{announcement, as_component, run_spec};

/// The runs as the scheduler's role reaches them, and the runners' key.
async fn queue(pool: &PgPool) -> (Runs, SealedRuns, OpeningKey) {
    let key = OpeningKey::generate();
    let runs = Runs::new(as_component(pool, Component::Scheduler).await);
    let asked = runs.sealed_to(key.sealing_key().clone());
    (runs, asked, key)
}

async fn ask(asked: &SealedRuns, spec: &RunSpec) -> PortResult<()> {
    asked
        .start(spec, &announcement(spec), &Cause::start())
        .await
}

fn r1() -> RunId {
    RunId("r1".into())
}

#[sqlx::test]
async fn gives_the_runner_the_run_with_its_credentials(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    let spec = run_spec("r1", 7);
    ask(&asked, &spec).await.unwrap();

    let claimed = runs.claim(&key, &[], &[]).await.unwrap();

    assert_eq!(claimed, Some(spec));
}

#[sqlx::test]
async fn gives_a_run_to_one_runner_alone(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    let (one, other) = tokio::join!(runs.claim(&key, &[], &[]), runs.claim(&key, &[], &[]));

    let claimed = [one.unwrap(), other.unwrap()];
    assert_eq!(claimed.iter().flatten().count(), 1, "{claimed:?}");
}

#[sqlx::test]
async fn erases_what_a_run_starts_from_once_claimed(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    runs.claim(&key, &[], &[]).await.unwrap();

    let kept: Option<Vec<u8>> = sqlx::query_scalar("SELECT ciphertext FROM runs")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(kept, None);
}

#[test]
fn leaves_every_credential_out_of_a_serialized_spec() {
    let spec = run_spec("r1", 7);

    let text = serde_json::to_string(&spec).unwrap();

    let kept = ["gateway-token", "shop-token", "billing-token"].map(|token| text.contains(token));
    assert_eq!(kept, [false; 3]);
}

#[sqlx::test]
async fn leaves_alone_a_run_asked_of_the_runners_of_another_key(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    let claimed = runs.claim(&OpeningKey::generate(), &[], &[]).await.unwrap();

    assert_eq!(claimed, None);
    assert!(!asked.list().await.unwrap()[0].ended);
}

#[sqlx::test]
async fn starts_no_run_moved_to_another_workspace(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    sqlx::query("UPDATE runs SET workspace_id = $1")
        .bind(Uuid::from_u128(2))
        .execute(&pool)
        .await
        .unwrap();

    let claimed = runs.claim(&key, &[], &[]).await.unwrap();

    assert_eq!(claimed, None);
    let listed = asked.list().await.unwrap();
    assert!(listed[0].ended && listed[0].failure.is_some(), "{listed:?}");
}

#[sqlx::test]
async fn refuses_a_second_run_of_a_ticket_that_has_one_going(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    let second = ask(&asked, &run_spec("r2", 7)).await;

    assert!(second.is_err());
    assert_eq!(asked.list().await.unwrap().len(), 1);
}

#[sqlx::test]
async fn ends_at_once_a_run_cancelled_before_a_runner_claims_it(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    asked.cancel(&r1()).await.unwrap();

    assert!(asked.list().await.unwrap()[0].ended);
    assert_eq!(runs.claim(&key, &[], &[]).await.unwrap(), None);
}

#[sqlx::test]
async fn no_longer_wants_a_claimed_run_once_cancelled(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    runs.claim(&key, &[], &[]).await.unwrap();

    asked.cancel(&r1()).await.unwrap();

    assert_eq!(runs.wanted(&[r1()]).await.unwrap(), []);
    let listed = asked.list().await.unwrap();
    assert!(
        listed[0].stopping.is_some() && !listed[0].ended,
        "{listed:?}"
    );
}

#[sqlx::test]
async fn keeps_its_own_runs_when_it_gives_up_those_of_the_others(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    asked.abandon_others().await.unwrap();

    assert!(!asked.list().await.unwrap()[0].ended);
}

#[sqlx::test]
async fn ends_every_run_another_fournil_left(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    runs.claim(&key, &[], &[]).await.unwrap();
    runs.started(&r1()).await.unwrap();
    ask(&asked, &run_spec("r2", 8)).await.unwrap();
    let next = runs.sealed_to(OpeningKey::generate().sealing_key().clone());

    next.abandon_others().await.unwrap();

    let ends: Vec<_> = asked
        .list()
        .await
        .unwrap()
        .into_iter()
        .map(|filed| (filed.run.0, filed.ended, filed.failure.is_some()))
        .collect();
    assert_eq!(
        ends,
        [
            ("r1".to_owned(), true, false),
            ("r2".to_owned(), true, true)
        ]
    );
}

#[sqlx::test]
async fn forgets_no_run_still_going(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    asked.forget(&r1()).await.unwrap();

    assert_eq!(asked.list().await.unwrap().len(), 1);
}

#[sqlx::test]
async fn lists_a_run_whose_announcement_it_cannot_read(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    sqlx::query("UPDATE runs SET announcement = '{}'")
        .execute(&pool)
        .await
        .unwrap();

    let listed = asked.list().await.unwrap();

    assert!(
        matches!(&listed[..], [run] if run.announcement.is_none()),
        "{listed:?}"
    );
}

#[sqlx::test]
async fn claims_first_the_run_of_the_workspace_served_the_longest_ago(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    let [first, second] = [1, 2].map(Uuid::from_u128);
    for (id, issue, workspace) in [("r1", 7, first), ("r2", 8, second)] {
        let mut spec = run_spec(id, issue);
        spec.charge.workspace = workspace;
        ask(&asked, &spec).await.unwrap();
    }

    let claimed = runs.claim(&key, &[], &[second, first]).await.unwrap();

    assert_eq!(claimed.unwrap().run, RunId("r2".into()));
}

#[sqlx::test]
async fn tells_a_run_that_lost_its_connection_from_one_cancelled(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    ask(&asked, &run_spec("r2", 8)).await.unwrap();

    asked.cancel(&r1()).await.unwrap();
    asked.disconnect(&RunId("r2".into())).await.unwrap();

    let stopping = asked.list().await.unwrap().into_iter();
    assert_eq!(
        stopping.map(|run| run.stopping).collect::<Vec<_>>(),
        [Some(Stopping::Cancelled), Some(Stopping::ConnectionLost)]
    );
}
