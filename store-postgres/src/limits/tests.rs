use domain::config::Component;
use sqlx::PgPool;

use super::*;
use crate::testing::as_component;

const WINDOW: Duration = Duration::from_mins(15);

fn of(key: u8, most: u32) -> Count {
    Count {
        key: [key; 32],
        most,
    }
}

/// The limits as one replica of the UI reaches them.
async fn replica(pool: &PgPool) -> Limits {
    Limits::new(as_component(pool, Component::Ui).await)
}

async fn rows(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM counted_attempts")
        .fetch_one(pool)
        .await
        .unwrap()
}

/// Lets `by` seconds go by for the attempts counted so far.
async fn age(pool: &PgPool, by: f64) {
    sqlx::query("UPDATE counted_attempts SET expires_at = expires_at - make_interval(secs => $1)")
        .bind(by)
        .execute(pool)
        .await
        .unwrap();
}

#[sqlx::test]
async fn refuses_past_the_limit_and_says_when_the_oldest_attempt_leaves(pool: PgPool) {
    let limits = replica(&pool).await;
    limits.count(&[of(1, 2)], WINDOW).await.unwrap();
    age(&pool, 600.0).await;
    limits.count(&[of(1, 2)], WINDOW).await.unwrap();

    let refused = limits.count(&[of(1, 2)], WINDOW).await;

    let Err(CountError::Full(wait)) = refused else {
        panic!("{refused:?}");
    };
    assert!((200..=300).contains(&wait.as_secs()), "{wait}");
}

#[sqlx::test]
async fn lets_no_more_than_the_limit_through_when_two_replicas_count_at_once(pool: PgPool) {
    let (one, other) = (replica(&pool).await, replica(&pool).await);
    let counting: Vec<_> = (0..20)
        .map(|n| {
            let limits = if n % 2 == 0 { &one } else { &other }.clone();
            // Named in another order by each half, which must not have them wait for each other.
            let mut counts = vec![of(1, 5), of(2, 50), of(3, 20)];
            counts.rotate_left(n % 3);
            tokio::spawn(async move { limits.count(&counts, WINDOW).await })
        })
        .collect();

    let mut passed = 0;
    for attempt in counting {
        match attempt.await.unwrap() {
            Ok(_) => passed += 1,
            Err(CountError::Full(_)) => {}
            Err(error) => panic!("{error:?}"),
        }
    }

    assert_eq!(passed, 5);
}

#[sqlx::test]
async fn adds_to_no_count_when_one_is_full(pool: PgPool) {
    let limits = replica(&pool).await;
    limits.count(&[of(1, 1)], WINDOW).await.unwrap();

    let refused = limits.count(&[of(1, 1), of(2, 1)], WINDOW).await;

    assert!(matches!(refused, Err(CountError::Full(_))), "{refused:?}");
    assert_eq!(rows(&pool).await, 1);
}

#[sqlx::test]
async fn lets_an_attempt_through_once_the_window_went_by_and_drops_the_old_ones(pool: PgPool) {
    let limits = replica(&pool).await;
    limits.count(&[of(1, 1)], WINDOW).await.unwrap();
    age(&pool, WINDOW.as_secs_f64()).await;

    let next = limits.count(&[of(1, 1)], WINDOW).await;

    assert!(next.is_ok(), "{next:?}");
    assert_eq!(rows(&pool).await, 1);
}

#[sqlx::test]
async fn takes_an_attempt_back_and_empties_the_count_it_names_alone(pool: PgPool) {
    let limits = replica(&pool).await;
    limits.count(&[of(1, 9), of(2, 9)], WINDOW).await.unwrap();
    let attempt = limits.count(&[of(1, 9), of(2, 9)], WINDOW).await.unwrap();

    limits.take_back(attempt, Some(&[1; 32])).await.unwrap();

    let left: Vec<Vec<u8>> = sqlx::query_scalar("SELECT count_key FROM counted_attempts")
        .fetch_all(&pool)
        .await
        .unwrap();
    assert_eq!(left, [vec![2; 32]]);
}
