use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use domain::command::Answer;
use domain::ports::PortError;
use domain::repo::RepoRef;
use domain::run::CommitId;
use domain::ticket::IssueNumber;
use sqlx::PgPool;
use store_postgres::testing::as_component;
use uuid::Uuid;

use super::*;
use crate::testing;

fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github", "acme/shop"),
        issue: IssueNumber(issue),
    }
}

/// Ticket `issue` of a repository no other issue is of.
fn own_repository(issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github", &format!("acme/{issue}")),
        issue: IssueNumber(issue),
    }
}

fn changes(head: &str) -> Command {
    Command::Changes {
        head: CommitId(head.into()),
    }
}

async fn ask(scheduler: &Commands, ticket: &TicketId, command: &Command) -> PortResult<Answer> {
    scheduler
        .ask(Uuid::nil(), ticket, command, &Cause::start(), true)
        .await
}

/// The queue as the scheduler and the publisher each reach it.
async fn queues(pool: &PgPool) -> (Commands, Commands) {
    let scheduler = as_component(pool, Component::Scheduler).await;
    let publisher = as_component(pool, Component::Publisher).await;
    (Commands::new(scheduler), Commands::new(publisher))
}

/// Works through the queue until `answered` is, or fails after ten seconds.
async fn work_until(
    queue: &Commands,
    publisher: MockPublishes,
    answered: impl Future<Output = ()>,
) {
    let shutdown = CancellationToken::new();
    let publisher = Arc::new(publisher);
    let stop = async {
        tokio::time::timeout(Duration::from_secs(10), answered)
            .await
            .expect("the publisher never answered");
        shutdown.cancel();
    };
    let (worked, ()) = tokio::join!(work(queue, &publisher, &shutdown), stop);
    worked.unwrap();
}

/// Completes once `command` of `ticket` is answered, one way or the other.
async fn answer(scheduler: &Commands, ticket: &TicketId, command: &Command) -> PortResult<Answer> {
    loop {
        match ask(scheduler, ticket, command).await {
            Ok(Answer::Waiting) => tokio::time::sleep(Duration::from_millis(20)).await,
            answered => return answered,
        }
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_a_command_filed_while_it_waits(pool: PgPool) {
    let (scheduler, queue) = queues(&pool).await;
    let mut publisher = MockPublishes::new();
    publisher
        .expect_execute()
        .returning(|_, _, _| Box::pin(async { Ok(Report::Done) }));
    let given = Mutex::new(None);

    work_until(&queue, publisher, async {
        let answered = answer(&scheduler, &ticket(1), &changes("tip")).await;
        *given.lock().unwrap() = Some(answered.unwrap());
    })
    .await;

    assert_eq!(
        given.into_inner().unwrap(),
        Some(Answer::Done(Report::Done))
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn tells_the_scheduler_the_causes_of_a_failure(pool: PgPool) {
    let (scheduler, queue) = queues(&pool).await;
    let mut publisher = MockPublishes::new();
    publisher.expect_execute().returning(|_, _, _| {
        Box::pin(async { Err(PortError::Transient("the forge is down".into())) })
    });
    let given = Mutex::new(String::new());

    work_until(&queue, publisher, async {
        let answered = answer(&scheduler, &ticket(1), &changes("tip")).await;
        *given.lock().unwrap() = answered.unwrap_err().to_string();
    })
    .await;

    let error = given.into_inner().unwrap();
    assert!(error.contains("the forge is down"), "{error}");
}

/// A publisher that counts, in `most`, the commands it was given at once.
fn slow(most: &Arc<AtomicUsize>) -> MockPublishes {
    let mut publisher = MockPublishes::new();
    let now = Arc::new(AtomicUsize::new(0));
    let most = Arc::clone(most);
    publisher.expect_execute().returning(move |_, _, _| {
        let (now, most) = (Arc::clone(&now), Arc::clone(&most));
        Box::pin(async move {
            most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(200)).await;
            now.fetch_sub(1, Ordering::SeqCst);
            Ok(Report::Done)
        })
    });
    publisher
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn does_the_commands_of_one_ticket_one_at_a_time(pool: PgPool) {
    let (scheduler, queue) = queues(&pool).await;
    let most = Arc::default();
    for head in ["a", "b", "c"] {
        ask(&scheduler, &ticket(1), &changes(head)).await.unwrap();
    }

    work_until(&queue, slow(&most), async {
        answer(&scheduler, &ticket(1), &changes("c")).await.unwrap();
    })
    .await;

    assert_eq!(most.load(Ordering::SeqCst), 1);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn does_the_commands_of_several_tickets_at_once_up_to_its_limit(pool: PgPool) {
    let (scheduler, queue) = queues(&pool).await;
    let most = Arc::default();
    for issue in 1..=6 {
        ask(&scheduler, &own_repository(issue), &changes("tip"))
            .await
            .unwrap();
    }

    work_until(&queue, slow(&most), async {
        for issue in 1..=6 {
            answer(&scheduler, &own_repository(issue), &changes("tip"))
                .await
                .unwrap();
        }
    })
    .await;

    assert_eq!(most.load(Ordering::SeqCst), AT_ONCE);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn ends_the_command_under_way_at_shutdown(pool: PgPool) {
    let (scheduler, queue) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes("tip")).await.unwrap();
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    let mut publisher = MockPublishes::new();
    publisher.expect_execute().returning(move |_, _, _| {
        let stop = stop.clone();
        Box::pin(async move {
            stop.cancel();
            tokio::time::sleep(Duration::from_millis(200)).await;
            Ok(Report::Done)
        })
    });

    work(&queue, &Arc::new(publisher), &shutdown).await.unwrap();

    let answered = ask(&scheduler, &ticket(1), &changes("tip")).await.unwrap();
    assert_eq!(answered, Answer::Done(Report::Done));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_only_the_clones_of_the_repositories_a_workspace_holds(pool: PgPool) {
    sqlx::raw_sql(
        "INSERT INTO workspaces (id, slug, display_name) \
         VALUES (gen_random_uuid(), 'acme', 'Acme'); \
         INSERT INTO workspace_repositories \
         (id, workspace_id, forge, repository_path, attached_at, detached_at) \
         SELECT gen_random_uuid(), id, 'github', path, now(), gone \
         FROM workspaces, (VALUES ('acme/shop', NULL), ('acme/old', now())) AS r (path, gone)",
    )
    .execute(&pool)
    .await
    .unwrap();
    let database = Database::from_pool(as_component(&pool, Component::Publisher).await);
    let shutdown = CancellationToken::new();
    let stop = shutdown.clone();
    let kept = Arc::new(Mutex::new(BTreeSet::new()));
    let seen = Arc::clone(&kept);
    let mut publisher = MockPublishes::new();
    publisher.expect_keep_only().returning(move |held| {
        seen.lock().unwrap().clone_from(held);
        stop.cancel();
        Box::pin(async {})
    });

    sweep(&database.workspaces(), &publisher, &shutdown).await;

    let expected = BTreeSet::from([("github".to_owned(), "acme/shop".to_owned())]);
    assert_eq!(*kept.lock().unwrap(), expected);
}

#[test]
fn refuses_clones_another_publisher_uses() {
    let dir = tempfile::tempdir().unwrap();
    let _first = lock(dir.path()).unwrap();

    let second = lock(dir.path());

    assert!(
        matches!(second, Err(PublishingError::Shared(_))),
        "{second:?}"
    );
}

#[sqlx::test(migrations = false)]
async fn runs_alone_as_the_publisher_s_role(pool: PgPool) {
    let dir = tempfile::tempdir().unwrap();
    let roles = store_postgres::testing::Roles::new();
    let mut config = testing::parse(&testing::minimal_config(dir.path(), "unused"));
    config.database = roles.config(&pool);
    store_postgres::migrate(&config.database).await.unwrap();
    let scheduler = Commands::new(pool.clone());
    let shutdown = CancellationToken::new();

    let ask = async {
        let answered = tokio::time::timeout(
            Duration::from_secs(10),
            answer(&scheduler, &ticket(1), &changes("tip")),
        )
        .await;
        shutdown.cancel();
        answered
    };
    let (stopped, answered) = tokio::join!(publisher(&config, shutdown.clone()), ask);

    roles.remove(&pool).await;
    assert!(stopped.is_ok(), "{stopped:?}");
    let error = answered.unwrap().unwrap_err().to_string();
    assert!(error.contains("no forge `github` is configured"), "{error}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_another_repository_while_one_hangs(pool: PgPool) {
    let (scheduler, queue) = queues(&pool).await;
    for issue in 1..=6 {
        ask(&scheduler, &ticket(issue), &changes("tip"))
            .await
            .unwrap();
    }
    ask(&scheduler, &own_repository(7), &changes("tip"))
        .await
        .unwrap();
    let mut publisher = MockPublishes::new();
    publisher.expect_execute().returning(|ticket, _, _| {
        let hangs = ticket.repo.path == "acme/shop";
        Box::pin(async move {
            if hangs {
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            Ok(Report::Done)
        })
    });
    let took = Mutex::new(Duration::MAX);

    work_until(&queue, publisher, async {
        let start = tokio::time::Instant::now();
        answer(&scheduler, &own_repository(7), &changes("tip"))
            .await
            .unwrap();
        *took.lock().unwrap() = start.elapsed();
    })
    .await;

    let took = took.into_inner().unwrap();
    assert!(took < Duration::from_millis(1500), "{took:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn fails_a_command_that_panics(pool: PgPool) {
    let (scheduler, queue) = queues(&pool).await;
    let mut publisher = MockPublishes::new();
    publisher
        .expect_execute()
        .returning(|_, _, _| Box::pin(async { panic!("a bug") }));
    let given = Mutex::new(String::new());

    work_until(&queue, publisher, async {
        let answered = answer(&scheduler, &ticket(1), &changes("tip")).await;
        *given.lock().unwrap() = answered.unwrap_err().to_string();
    })
    .await;

    let error = given.into_inner().unwrap();
    assert!(error.contains("it panicked"), "{error}");
}
