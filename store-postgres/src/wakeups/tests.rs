use super::*;

#[sqlx::test]
async fn listens_again_though_each_wait_is_given_up_early(pool: PgPool) {
    let mut wakeups = Wakeups::listen(&pool, "fournil_test").await.unwrap();
    wakeups.lost();

    for _ in 0..80 {
        let _ = tokio::time::timeout(Duration::from_millis(100), wakeups.wait()).await;
    }

    assert!(wakeups.listener.is_some());
}
