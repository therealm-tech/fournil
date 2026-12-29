use domain::config::Component;
use domain::ports::runner::Runs as _;
use sqlx::PgPool;

use super::*;
use crate::testing::{announcement, as_component, run_spec};

/// The runs as a runner's role reaches them, as the scheduler's does, and the runners' key.
async fn queue(pool: &PgPool) -> (HeldRuns, SealedRuns, OpeningKey) {
    let key = OpeningKey::generate();
    let runs = runner(pool, &key).await;
    let asked = Runs::new(as_component(pool, Component::Scheduler).await)
        .sealed_to(key.sealing_key().clone());
    (runs, asked, key)
}

async fn runner(pool: &PgPool, key: &OpeningKey) -> HeldRuns {
    Runs::new(as_component(pool, Component::Runner).await).held_with(key.clone())
}

/// Has the runner of every run claimed silent for `silence`.
async fn silent_for(pool: &PgPool, silence: Duration) {
    sqlx::query("UPDATE runs SET renewed_at = now() - make_interval(secs => $1)")
        .bind(silence.as_secs_f64())
        .execute(pool)
        .await
        .unwrap();
}

/// How each run stands: its id, whether it ended, and whether it failed to start.
async fn ends(asked: &SealedRuns) -> Vec<(String, bool, bool)> {
    let listed = asked.list().await.unwrap().into_iter();
    listed
        .map(|filed| (filed.run.0, filed.ended, filed.failure.is_some()))
        .collect()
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
    let (runs, asked, _) = queue(&pool).await;
    let spec = run_spec("r1", 7);
    ask(&asked, &spec).await.unwrap();

    let claimed = runs.claim(&[], &[]).await.unwrap();

    assert_eq!(claimed, Some(spec));
}

#[sqlx::test]
async fn gives_a_run_to_one_runner_alone(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    let second = runner(&pool, &key).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    let (one, other) = tokio::join!(runs.claim(&[], &[]), second.claim(&[], &[]));

    let claimed = [one.unwrap(), other.unwrap()];
    assert_eq!(claimed.iter().flatten().count(), 1, "{claimed:?}");
}

#[sqlx::test]
async fn erases_what_a_run_starts_from_once_claimed(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    runs.claim(&[], &[]).await.unwrap();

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
    let (_, asked, _) = queue(&pool).await;
    let other = runner(&pool, &OpeningKey::generate()).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    let claimed = other.claim(&[], &[]).await.unwrap();

    assert_eq!(claimed, None);
    assert!(!asked.list().await.unwrap()[0].ended);
}

#[sqlx::test]
async fn starts_no_run_moved_to_another_workspace(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    sqlx::query("UPDATE runs SET workspace_id = $1")
        .bind(Uuid::from_u128(2))
        .execute(&pool)
        .await
        .unwrap();

    let claimed = runs.claim(&[], &[]).await.unwrap();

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
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();

    asked.cancel(&r1()).await.unwrap();

    assert!(asked.list().await.unwrap()[0].ended);
    assert_eq!(runs.claim(&[], &[]).await.unwrap(), None);
}

#[sqlx::test]
async fn no_longer_wants_a_claimed_run_once_cancelled(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    runs.claim(&[], &[]).await.unwrap();

    asked.cancel(&r1()).await.unwrap();

    let held = runs.renew(&[r1()]).await.unwrap();
    assert!(matches!(&held[..], [run] if !run.wanted), "{held:?}");
    let listed = asked.list().await.unwrap();
    assert!(
        listed[0].stopping.is_some() && !listed[0].ended,
        "{listed:?}"
    );
}

#[sqlx::test]
async fn renews_the_other_runs_while_the_row_of_one_is_held(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    ask(&asked, &run_spec("r2", 8)).await.unwrap();
    runs.claim(&[], &[]).await.unwrap();
    runs.claim(&[], &[]).await.unwrap();
    let mut holding = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM runs WHERE run_id = 'r1' FOR NO KEY UPDATE")
        .execute(&mut *holding)
        .await
        .unwrap();

    let mut held = runs.renew(&[r1(), RunId("r2".into())]).await.unwrap();

    held.sort_by(|a, b| a.run.0.cmp(&b.run.0));
    let renewed: Vec<_> = held.iter().map(|run| (&*run.run.0, run.renewed)).collect();
    assert_eq!(renewed, [("r1", false), ("r2", true)]);
}

#[sqlx::test]
async fn renews_on_another_connection_once_one_no_longer_answers(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    runs.claim(&[], &[]).await.unwrap();
    runs.renew(&[r1()]).await.unwrap();
    let mut locked = pool.begin().await.unwrap();
    sqlx::query("LOCK TABLE runs")
        .execute(&mut *locked)
        .await
        .unwrap();
    let asked_twice = [r1()];
    let unanswered = runs.renew(&asked_twice);
    tokio::time::timeout(Duration::from_millis(200), unanswered)
        .await
        .unwrap_err();
    locked.rollback().await.unwrap();

    let held = runs.renew(&[r1()]).await.unwrap();

    assert_eq!(held.len(), 1);
}

#[sqlx::test]
async fn keeps_a_run_that_waits_for_a_runner_and_one_whose_runner_renews_it(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    runs.claim(&[], &[]).await.unwrap();
    silent_for(&pool, PATIENCE * 2).await;
    runs.renew(&[r1()]).await.unwrap();
    ask(&asked, &run_spec("r2", 8)).await.unwrap();

    asked.end_abandoned().await.unwrap();

    let kept = [
        ("r1".to_owned(), false, false),
        ("r2".to_owned(), false, false),
    ];
    assert_eq!(ends(&asked).await, kept);
}

#[sqlx::test]
async fn ends_the_runs_of_a_runner_gone_silent(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    for (id, issue) in [("r1", 7), ("r2", 8)] {
        ask(&asked, &run_spec(id, issue)).await.unwrap();
        runs.claim(&[], &[]).await.unwrap();
    }
    runs.started(&r1()).await.unwrap();
    silent_for(&pool, PATIENCE * 2).await;

    asked.end_abandoned().await.unwrap();

    let ended = [
        ("r1".to_owned(), true, false),
        ("r2".to_owned(), true, true),
    ];
    assert_eq!(ends(&asked).await, ended);
}

#[sqlx::test]
async fn ends_a_run_no_runner_of_its_key_can_claim(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    runs.claim(&[], &[]).await.unwrap();
    ask(&asked, &run_spec("r2", 8)).await.unwrap();
    let next = asked
        .runs
        .sealed_to(OpeningKey::generate().sealing_key().clone());

    next.end_abandoned().await.unwrap();

    let stand = [
        ("r1".to_owned(), false, false),
        ("r2".to_owned(), true, true),
    ];
    assert_eq!(ends(&asked).await, stand);
}

#[sqlx::test]
async fn counts_the_runs_no_runner_claims(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    runs.claim(&[], &[]).await.unwrap();
    ask(&asked, &run_spec("r2", 8)).await.unwrap();
    let just_filed = asked.overdue().await.unwrap();
    sqlx::query("UPDATE runs SET filed_at = now() - interval '1 hour'")
        .execute(&pool)
        .await
        .unwrap();

    let overdue = asked.overdue().await.unwrap();

    assert_eq!((just_filed, overdue), (0, 1));
}

#[sqlx::test]
async fn holds_no_run_ended_without_its_runner(pool: PgPool) {
    let (runs, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    runs.claim(&[], &[]).await.unwrap();
    silent_for(&pool, PATIENCE * 2).await;
    asked.end_abandoned().await.unwrap();

    let held = runs.renew(&[r1()]).await.unwrap();

    assert_eq!(held, []);
}

#[sqlx::test]
async fn lets_no_runner_change_the_run_of_another(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    let other = runner(&pool, &key).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    runs.claim(&[], &[]).await.unwrap();

    other.ended(&r1(), None).await.unwrap();

    assert_eq!(other.renew(&[r1()]).await.unwrap(), []);
    assert_eq!(ends(&asked).await, [("r1".to_owned(), false, false)]);
}

#[sqlx::test]
async fn tells_the_runs_a_runner_holds_from_those_over_or_unknown(pool: PgPool) {
    let (runs, asked, key) = queue(&pool).await;
    for (id, issue) in [("r1", 7), ("r2", 8)] {
        ask(&asked, &run_spec(id, issue)).await.unwrap();
        runs.claim(&[], &[]).await.unwrap();
    }
    runs.ended(&RunId("r2".into()), None).await.unwrap();
    let known = ["r1", "r2", "gone"].map(|id| RunId(id.into()));

    let live = runner(&pool, &key).await.live(&known).await.unwrap();

    assert_eq!(live, [r1()]);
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
    let (runs, asked, _) = queue(&pool).await;
    let [first, second] = [1, 2].map(Uuid::from_u128);
    for (id, issue, workspace) in [("r1", 7, first), ("r2", 8, second)] {
        let mut spec = run_spec(id, issue);
        spec.charge.workspace = workspace;
        ask(&asked, &spec).await.unwrap();
    }

    let claimed = runs.claim(&[], &[second, first]).await.unwrap();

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

/// Has the engine of every run going since `ago`.
async fn started(pool: &PgPool, ago: Duration) {
    sqlx::query(
        "UPDATE runs SET encapsulated_key = NULL, ciphertext = NULL, claimed_at = now(), \
         runner_id = gen_random_uuid(), renewed_at = now(), \
         started_at = now() - make_interval(secs => $1)",
    )
    .bind(ago.as_secs_f64())
    .execute(pool)
    .await
    .unwrap();
}

const HOUR: Duration = Duration::from_hours(1);

/// Run `run` of ticket `issue`, in `workspace`.
fn of(workspace: Uuid, run: &str, issue: u64) -> RunSpec {
    let mut spec = run_spec(run, issue);
    spec.charge.workspace = workspace;
    spec
}

#[sqlx::test]
async fn stops_the_runs_past_the_longest_they_may_last(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    started(&pool, 2 * HOUR).await;
    ask(&asked, &run_spec("r2", 8)).await.unwrap();

    let stopped = asked.time_out(HOUR).await.unwrap();

    assert_eq!(stopped, [r1()]);
    let listed = asked.list().await.unwrap();
    assert_eq!(listed[0].stopping, Some(Stopping::TimedOut));
    assert_eq!(listed[1].stopping, None);
}

#[sqlx::test]
async fn leaves_a_run_already_asked_to_stop_with_its_reason(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    started(&pool, 2 * HOUR).await;
    asked.disconnect(&r1()).await.unwrap();

    let stopped = asked.time_out(HOUR).await.unwrap();

    assert_eq!(stopped, []);
    let listed = asked.list().await.unwrap();
    assert_eq!(listed[0].stopping, Some(Stopping::ConnectionLost));
}

#[sqlx::test]
async fn gives_the_runs_of_a_user_the_time_of_their_exception(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    let (acme, ada) = crate::providers::tests::workspace(&pool, "acme").await;
    let day = crate::quotas::QuotaException {
        concurrent_runs: None,
        run_minutes: std::num::NonZeroU32::new(24 * 60),
    };
    let quotas = crate::quotas::Quotas::new(pool.clone());
    quotas.set_exception(ada, day).await.unwrap();
    ask(&asked, &of(acme, "r1", 7)).await.unwrap();
    ask(&asked, &run_spec("r2", 8)).await.unwrap();
    started(&pool, 2 * HOUR).await;

    let stopped = asked.time_out(HOUR).await.unwrap();

    assert_eq!(stopped, [RunId("r2".into())]);
}

#[sqlx::test]
async fn keeps_counting_a_run_in_its_creators_quota_once_its_workspace_is_deleted(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    let (acme, ada) = crate::providers::tests::workspace(&pool, "acme").await;
    ask(&asked, &of(acme, "r1", 7)).await.unwrap();

    sqlx::query("DELETE FROM workspaces")
        .execute(&pool)
        .await
        .unwrap();

    assert_eq!(asked.list().await.unwrap()[0].quota_holder, ada);
}

#[sqlx::test]
async fn lets_no_runner_change_whose_quota_a_run_counts_in(pool: PgPool) {
    let runner = as_component(&pool, Component::Runner).await;

    let changed =
        sqlx::query("UPDATE runs SET quota_holder = gen_random_uuid(), timed_out = FALSE")
            .execute(&runner)
            .await;

    assert!(changed.is_err());
}

#[sqlx::test]
async fn stops_the_other_overlong_runs_while_the_row_of_one_is_held(pool: PgPool) {
    let (_, asked, _) = queue(&pool).await;
    ask(&asked, &run_spec("r1", 7)).await.unwrap();
    ask(&asked, &run_spec("r2", 8)).await.unwrap();
    started(&pool, 2 * HOUR).await;
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM runs WHERE run_id = 'r1' FOR NO KEY UPDATE")
        .execute(&mut *holder)
        .await
        .unwrap();

    let stopped = tokio::time::timeout(Duration::from_secs(5), asked.time_out(HOUR)).await;

    assert_eq!(
        stopped.expect("waits for the row").unwrap(),
        [RunId("r2".into())]
    );
}
