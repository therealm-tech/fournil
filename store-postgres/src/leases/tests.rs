use std::collections::BTreeMap;

use domain::budget::{Tokens, Usage};
use domain::config::Component;
use sqlx::PgPool;

use super::*;
use crate::testing::{as_component, follow};

const TTL: Duration = Duration::from_secs(30);
const TOKEN: TokenDigest = [1; 32];

fn lease<'a>(run: &'a str, token: &'a TokenDigest) -> NewLease<'a> {
    NewLease {
        run,
        token,
        kind: ProviderKind::OpenaiCompatible,
        base_url: Some("https://llm.example/v1"),
        model: "qwen",
        prices: Some("{}"),
        credential: None,
        budget: Some(Usd(1.0)),
        day: None,
    }
}

fn dollars(tokens: u64, usd: f64) -> Usage {
    Usage {
        tokens: Tokens(tokens),
        cost: Some(Usd(usd)),
    }
}

/// The leases as the scheduler and the gateway reach them.
struct Roles {
    scheduler: Leases,
    gateway: Leases,
    pool: PgPool,
}

impl Roles {
    async fn on(pool: &PgPool) -> Self {
        Self {
            scheduler: Leases::new(as_component(pool, Component::Scheduler).await),
            gateway: Leases::new(as_component(pool, Component::Gateway).await),
            pool: pool.clone(),
        }
    }

    /// Opens the lease of a run that a runner follows.
    async fn open(&self, lease: NewLease<'_>) {
        follow(&self.pool, lease.run, Duration::ZERO).await;
        self.scheduler.open(lease).await.unwrap();
    }

    /// Whether a new call of the run `token` belongs to begins.
    async fn begins(&self, token: &TokenDigest) -> Begun {
        let call = Uuid::now_v7();
        let begun = self.gateway.begin_call(token, call, Uuid::nil(), TTL, 8);
        begun.await.unwrap()
    }

    async fn begin(&self, token: &TokenDigest, ttl: Duration) -> Uuid {
        let call = Uuid::now_v7();
        let begun = self.gateway.begin_call(token, call, Uuid::nil(), ttl, 8);
        assert!(matches!(begun.await.unwrap(), Begun::Yes(_)));
        call
    }

    /// Begins a call that reserves `reservation`.
    async fn reserved(&self, run: &str, token: &TokenDigest, reservation: Usage) -> Uuid {
        let call = self.begin(token, TTL).await;
        let reserved = self.gateway.reserve(run, call, reservation).await.unwrap();
        assert_eq!(reserved, Reserved::Yes);
        call
    }

    async fn used(&self, run: &str) -> Metered {
        self.gateway.used(&[run.to_owned()]).await.unwrap()[0].1
    }
}

#[sqlx::test]
async fn reserves_for_a_run_without_a_budget_whatever_it_used(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let unbounded = NewLease {
        budget: None,
        ..lease("r1", &TOKEN)
    };
    roles.open(unbounded).await;
    roles.reserved("r1", &TOKEN, dollars(10, 1e6)).await;
    let call = roles.begin(&TOKEN, TTL).await;

    let reserved = roles.gateway.reserve("r1", call, dollars(10, 1e6)).await;

    assert_eq!(reserved.unwrap(), Reserved::Yes);
}

#[sqlx::test]
async fn counts_the_tokens_of_a_run_with_neither_budget_nor_price(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let unpriced = NewLease {
        budget: None,
        prices: None,
        ..lease("r1", &TOKEN)
    };
    roles.open(unpriced).await;
    let tokens = |count| Usage {
        tokens: Tokens(count),
        cost: None,
    };
    let call = roles.reserved("r1", &TOKEN, tokens(100)).await;

    let standing = roles.gateway.charge("r1", call, tokens(40)).await.unwrap();

    assert_eq!(standing, Standing::UnderWay);
    assert_eq!(
        roles.used("r1").await,
        Metered {
            usage: tokens(40),
            spent: false,
        }
    );
}

#[sqlx::test]
async fn holds_back_a_call_when_those_under_way_reserved_the_budget(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    roles.reserved("r1", &TOKEN, dollars(10, 1.0)).await;
    let call = roles.begin(&TOKEN, TTL).await;

    let reserved = roles.gateway.reserve("r1", call, dollars(10, 0.1)).await;

    assert_eq!(reserved.unwrap(), Reserved::Held);
}

#[sqlx::test]
async fn reserves_nothing_once_the_budget_is_spent(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let first = roles.reserved("r1", &TOKEN, dollars(10, 1.0)).await;
    let used = dollars(10, 1.0);
    roles
        .gateway
        .end_call("r1", first, used, false)
        .await
        .unwrap();
    let call = roles.begin(&TOKEN, TTL).await;

    let reserved = roles.gateway.reserve("r1", call, dollars(10, 0.1)).await;

    assert_eq!(reserved.unwrap(), Reserved::Spent);
}

#[sqlx::test]
async fn bills_a_total_charged_twice_once(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.reserved("r1", &TOKEN, dollars(100, 0.5)).await;
    let total = dollars(40, 0.25);
    roles.gateway.charge("r1", call, total).await.unwrap();

    roles.gateway.charge("r1", call, total).await.unwrap();

    assert_eq!(roles.used("r1").await.usage, total);
}

#[sqlx::test]
async fn gives_back_what_a_call_reserved_and_did_not_use(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let first = roles.reserved("r1", &TOKEN, dollars(100, 1.0)).await;
    let used = dollars(10, 0.25);
    roles
        .gateway
        .end_call("r1", first, used, false)
        .await
        .unwrap();
    let call = roles.begin(&TOKEN, TTL).await;

    let reserved = roles.gateway.reserve("r1", call, dollars(10, 0.5)).await;

    assert_eq!(reserved.unwrap(), Reserved::Yes);
    assert_eq!(roles.used("r1").await.usage, used);
}

#[sqlx::test]
async fn bills_an_expired_call_what_it_used_and_still_reserves(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.begin(&TOKEN, Duration::ZERO).await;
    let reservation = dollars(100, 0.5);
    roles
        .gateway
        .reserve("r1", call, reservation)
        .await
        .unwrap();
    let partly = dollars(40, 0.25);
    roles.gateway.charge("r1", call, partly).await.unwrap();

    let ended = roles.gateway.end_expired().await.unwrap();

    assert_eq!(ended, 1);
    assert_eq!(roles.used("r1").await.usage, reservation);
}

#[sqlx::test]
async fn leaves_the_calls_a_replica_renews_under_way(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.begin(&TOKEN, Duration::ZERO).await;
    let gone = roles.gateway.renew(Uuid::nil(), &[call], TTL).await;

    let ended = roles.gateway.end_expired().await.unwrap();

    assert_eq!((gone.unwrap(), ended), (vec![], 0));
}

#[sqlx::test]
async fn tells_a_replica_which_of_its_calls_were_ended(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.begin(&TOKEN, Duration::ZERO).await;
    roles.gateway.end_expired().await.unwrap();

    let gone = roles.gateway.renew(Uuid::nil(), &[call], TTL).await;

    assert_eq!(gone.unwrap(), [call]);
}

#[sqlx::test]
async fn bills_a_call_ended_elsewhere_nothing_more(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.begin(&TOKEN, Duration::ZERO).await;
    roles.gateway.end_expired().await.unwrap();

    let standing = roles.gateway.charge("r1", call, dollars(9, 0.9)).await;

    assert_eq!(standing.unwrap(), Standing::Ended);
    assert_eq!(roles.used("r1").await.usage, dollars(0, 0.0));
}

#[sqlx::test]
async fn begins_no_call_past_the_most_a_run_may_have(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    for _ in 0..8 {
        roles.begin(&TOKEN, TTL).await;
    }

    let begun = roles
        .gateway
        .begin_call(&TOKEN, Uuid::now_v7(), Uuid::nil(), TTL, 8)
        .await;

    assert_eq!(begun.unwrap(), Begun::TooMany);
}

#[sqlx::test]
async fn begins_and_reserves_nothing_once_the_run_is_closed(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.begin(&TOKEN, TTL).await;
    roles.scheduler.mark_closed("r1").await.unwrap();

    let begun = roles
        .gateway
        .begin_call(&TOKEN, Uuid::now_v7(), Uuid::nil(), TTL, 8)
        .await;
    let reserved = roles.gateway.reserve("r1", call, dollars(1, 0.1)).await;

    assert_eq!(begun.unwrap(), Begun::Unknown);
    assert_eq!(reserved.unwrap(), Reserved::Closed);
}

#[sqlx::test]
async fn begins_no_call_of_a_run_its_runner_no_longer_shows(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    follow(&pool, "r1", PATIENCE + Duration::from_secs(1)).await;

    let begun = roles.begins(&TOKEN).await;

    assert_eq!(begun, Begun::Unknown);
}

#[sqlx::test]
async fn begins_no_call_of_a_run_shown_long_before_the_clock_was_set_back(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    sqlx::query("UPDATE runs SET renewed_at = now() + interval '1 hour'")
        .execute(&pool)
        .await
        .unwrap();

    let begun = roles.begins(&TOKEN).await;

    assert_eq!(begun, Begun::Unknown);
}

#[sqlx::test]
async fn begins_no_call_of_a_run_no_runner_claimed(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    sqlx::query(
        "UPDATE runs SET claimed_at = NULL, runner_id = NULL, renewed_at = NULL, \
         encapsulated_key = '', ciphertext = ''",
    )
    .execute(&pool)
    .await
    .unwrap();

    let begun = roles.begins(&TOKEN).await;

    assert_eq!(begun, Begun::Unknown);
}

#[sqlx::test]
async fn begins_no_call_of_a_run_that_ended_with_its_lease_open(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    sqlx::query("UPDATE runs SET ended_at = now()")
        .execute(&pool)
        .await
        .unwrap();

    let begun = roles.begins(&TOKEN).await;

    assert_eq!(begun, Begun::Unknown);
}

#[sqlx::test]
async fn begins_the_calls_of_a_run_still_followed_long_after_its_lease_opened(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    sqlx::query("UPDATE gateway_leases SET opened_at = now() - interval '7 days'")
        .execute(&pool)
        .await
        .unwrap();
    follow(&pool, "r1", PATIENCE / 2).await;

    let begun = roles.begins(&TOKEN).await;

    assert!(matches!(begun, Begun::Yes(_)), "{begun:?}");
}

#[sqlx::test]
async fn reserves_nothing_for_a_call_begun_before_its_runner_fell_silent(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.begin(&TOKEN, TTL).await;
    follow(&pool, "r1", PATIENCE + Duration::from_secs(1)).await;

    let reserved = roles.gateway.reserve("r1", call, dollars(1, 0.1)).await;

    assert_eq!(reserved.unwrap(), Reserved::Closed);
}

/// Holds the row of the only lease until its run, silent since almost too long, is so for good.
async fn held_past_the_patience(pool: &PgPool) {
    let almost = PATIENCE.checked_sub(Duration::from_secs(1)).unwrap();
    follow(pool, "r1", almost).await;
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM gateway_leases FOR UPDATE")
        .execute(&mut *holder)
        .await
        .unwrap();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs(2)).await;
        holder.commit().await.unwrap();
    });
}

#[sqlx::test]
async fn begins_no_call_whose_run_falls_silent_while_it_waits_for_the_lease(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    held_past_the_patience(&pool).await;

    let begun = roles.begins(&TOKEN).await;

    assert_eq!(begun, Begun::Unknown);
}

#[sqlx::test]
async fn reserves_nothing_for_a_run_that_falls_silent_while_the_call_waits(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.begin(&TOKEN, TTL).await;
    held_past_the_patience(&pool).await;

    let reserved = roles.gateway.reserve("r1", call, dollars(1, 0.1)).await;

    assert_eq!(reserved.unwrap(), Reserved::Closed);
}

#[sqlx::test]
async fn keeps_what_a_run_nobody_follows_used_until_it_is_settled(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let ended = roles.reserved("r1", &TOKEN, dollars(100, 0.5)).await;
    let used = dollars(40, 0.25);
    roles
        .gateway
        .end_call("r1", ended, used, false)
        .await
        .unwrap();
    roles.reserved("r1", &TOKEN, dollars(10, 0.125)).await;
    follow(&pool, "r1", PATIENCE * 100).await;

    let settled = roles.scheduler.settle_all_but(&[]).await.unwrap();

    let used: Vec<_> = settled
        .into_iter()
        .map(|(run, metered)| (run, metered.unwrap().usage))
        .collect();
    assert_eq!(used, [("r1".to_owned(), dollars(50, 0.375))]);
}

#[sqlx::test]
async fn settles_a_run_the_same_twice_with_its_calls_billed_what_they_reserved(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    roles.reserved("r1", &TOKEN, dollars(100, 0.5)).await;

    let last = roles.scheduler.settle("r1").await.unwrap();

    assert_eq!(last.unwrap().usage, dollars(100, 0.5));
    assert_eq!(roles.scheduler.settle("r1").await.unwrap(), last);
}

#[sqlx::test]
async fn deletes_no_lease_still_open(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;

    roles.scheduler.delete("r1").await.unwrap();

    assert_eq!(roles.used("r1").await.usage, dollars(0, 0.0));
}

#[sqlx::test]
async fn settles_the_runs_that_are_not_active_alone(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("left", &TOKEN)).await;
    let active = lease("active", &[2; 32]);
    roles.open(active).await;
    roles.reserved("left", &TOKEN, dollars(100, 0.5)).await;

    let settled = roles.scheduler.settle_all_but(&["active".to_owned()]).await;

    let used: Vec<_> = settled
        .unwrap()
        .into_iter()
        .map(|(run, metered)| (run, metered.unwrap().usage))
        .collect();
    assert_eq!(used, [("left".to_owned(), dollars(100, 0.5))]);
}

#[sqlx::test]
async fn names_the_run_it_cannot_settle_beside_those_it_does(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("held", &TOKEN)).await;
    let free = lease("free", &[2; 32]);
    roles.open(free).await;
    let mut holder = pool.begin().await.unwrap();
    sqlx::query("SELECT 1 FROM gateway_leases WHERE run_id = 'held' FOR UPDATE")
        .execute(&mut *holder)
        .await
        .unwrap();
    let store = roles.scheduler.apart(1, Duration::from_secs(3));

    let settled = store.settle_all_but(&[]).await.unwrap();

    let settled: BTreeMap<_, _> = settled
        .into_iter()
        .map(|(run, metered)| (run, metered.is_some()))
        .collect();
    let expected = [("free".to_owned(), true), ("held".to_owned(), false)];
    assert_eq!(settled, BTreeMap::from(expected));
}

#[sqlx::test]
async fn caps_the_tokens_of_a_run_rather_than_failing_to_end_its_calls(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    sqlx::query("UPDATE gateway_leases SET used_tokens = $1")
        .bind(1_i64 << 62)
        .execute(&pool)
        .await
        .unwrap();
    roles.reserved("r1", &TOKEN, dollars(u64::MAX, 0.5)).await;

    let settled = roles.scheduler.settle("r1").await.unwrap().unwrap();

    assert_eq!(settled.usage, dollars(1 << 62, 0.5));
}

/// Two runs on the day of one budget, of a dollar.
async fn sharing(roles: &Roles, spent: f64) -> [TokenDigest; 2] {
    let day = SharedDay {
        budget: Uuid::from_u128(1),
        day: jiff::civil::date(2026, 12, 13),
        limit: Usd(1.0),
        spent: Usd(spent),
    };
    let tokens = [[1; 32], [2; 32]];
    for (run, token) in ["r1", "r2"].into_iter().zip(&tokens) {
        let shared = NewLease {
            budget: None,
            day: Some(day),
            ..lease(run, token)
        };
        roles.open(shared).await;
    }
    tokens
}

#[sqlx::test]
async fn holds_back_a_run_when_another_reserved_the_day_they_share(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let [first, second] = sharing(&roles, 0.0).await;
    roles.reserved("r1", &first, dollars(10, 1.0)).await;
    let call = roles.begin(&second, TTL).await;

    let reserved = roles.gateway.reserve("r2", call, dollars(10, 0.1)).await;

    assert_eq!(reserved.unwrap(), Reserved::Held);
}

#[sqlx::test]
async fn counts_a_run_spent_once_another_spent_the_day_they_share(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let [first, _] = sharing(&roles, 0.5).await;
    let call = roles.reserved("r1", &first, dollars(10, 0.5)).await;

    roles
        .gateway
        .end_call("r1", call, dollars(10, 0.5), false)
        .await
        .unwrap();

    assert!(roles.used("r2").await.spent);
}

#[sqlx::test]
async fn keeps_what_a_closed_run_spent_of_the_day_it_shared(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    let [first, second] = sharing(&roles, 0.0).await;
    roles.reserved("r1", &first, dollars(10, 1.0)).await;
    roles.scheduler.settle("r1").await.unwrap();
    roles.scheduler.delete("r1").await.unwrap();
    let call = roles.begin(&second, TTL).await;

    let reserved = roles.gateway.reserve("r2", call, dollars(10, 0.1)).await;

    assert_eq!(reserved.unwrap(), Reserved::Spent);
}

#[sqlx::test]
async fn hears_of_a_charge(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.reserved("r1", &TOKEN, dollars(10, 0.5)).await;
    let mut changes = roles.scheduler.changes().await.unwrap();
    let total = dollars(5, 0.1);
    roles.gateway.charge("r1", call, total).await.unwrap();

    let heard = tokio::time::timeout(Duration::from_secs(5), changes.next()).await;

    assert!(matches!(heard, Ok(Ok(()))));
}

#[sqlx::test]
async fn refuses_a_second_lease_for_a_run(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;

    let opened = roles.scheduler.open(lease("r1", &[2; 32])).await;

    assert!(matches!(opened, Err(OpenError::AlreadyOpen)));
}

#[sqlx::test]
async fn counts_tokens_past_what_the_column_holds_without_failing(pool: PgPool) {
    let roles = Roles::on(&pool).await;
    roles.open(lease("r1", &TOKEN)).await;
    let call = roles.begin(&TOKEN, TTL).await;

    let reserved = roles
        .gateway
        .reserve("r1", call, dollars(u64::MAX, 0.1))
        .await;

    assert_eq!(reserved.unwrap(), Reserved::Yes);
}
