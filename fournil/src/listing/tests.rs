use domain::config::Component;
use domain::connection::{CredentialFacts, MockConnectionCheck};
use sqlx::PgPool;
use store_postgres::accounts::Window;
use store_postgres::repositories::Candidate;
use uuid::Uuid;

use super::*;
use crate::testing::{gitlab, keyring, workspace};

const GITLAB: &str = "https://gitlab.example";

/// A GitLab connection of the workspace `acme`, due for its first list.
async fn connection(pool: &PgPool) -> (Uuid, Uuid) {
    let acme = workspace(pool, "acme").await;
    let facts = CredentialFacts {
        account: "bot".to_owned(),
        scopes: Vec::new(),
        expires_at: None,
    };
    let connection = gitlab(pool, acme, GITLAB, "glpat-secret", &facts).await;
    (acme.id, connection.id)
}

fn answering(answer: Result<&'static [&'static str], CheckFailure>) -> MockConnectionCheck {
    let mut check = MockConnectionCheck::new();
    check
        .expect_repositories()
        .withf(|kind, url, _, token| {
            *kind == ConnectionKind::GitlabToken
                && url == GITLAB
                && token.expose() == "glpat-secret"
        })
        .returning(move |_, _, _, _| {
            let answer = answer.clone().map(|paths| {
                paths
                    .iter()
                    .map(|path| ReachableRepository {
                        path: (*path).to_owned(),
                        administered: true,
                    })
                    .collect()
            });
            Box::pin(async move { answer })
        });
    check
}

fn never_asked() -> MockConnectionCheck {
    let mut check = MockConnectionCheck::new();
    check.expect_repositories().never();
    check
}

/// The listing, as the scheduler's role reaches `pool`.
async fn listing(
    pool: &PgPool,
    keyring: Option<Keyring>,
    hosts: &[&str],
    check: MockConnectionCheck,
) -> Listing<MockConnectionCheck> {
    let pool = store_postgres::testing::as_component(pool, Component::Scheduler).await;
    let hosts = AllowedHosts(hosts.iter().map(|host| (*host).to_owned()).collect());
    Listing::new(Database::from_pool(pool), keyring, hosts, check)
}

async fn reached(pool: &PgPool, (workspace, connection): (Uuid, Uuid)) -> Vec<String> {
    let window = Window {
        limit: 10,
        offset: 0,
    };
    let page = Database::from_pool(pool.clone())
        .repositories()
        .candidates(workspace, connection, "", window)
        .await
        .unwrap()
        .unwrap();
    page.items
        .into_iter()
        .map(|Candidate { path, .. }| path)
        .collect()
}

fn soon() -> jiff::Timestamp {
    after(jiff::Timestamp::now(), Duration::from_secs(1))
}

async fn due_at(pool: &PgPool, now: jiff::Timestamp) -> usize {
    let connections = Database::from_pool(pool.clone()).connections();
    connections.list_due(now, 10).await.unwrap().len()
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn records_what_a_new_connection_reaches(pool: PgPool) {
    let created = connection(&pool).await;
    let check = answering(Ok(&["acme/shop", "acme/web"]));

    listing(&pool, Some(keyring()), &["gitlab.example"], check)
        .await
        .list(soon())
        .await;

    assert_eq!(reached(&pool, created).await, ["acme/shop", "acme/web"]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn holds_a_list_for_ten_minutes(pool: PgPool) {
    connection(&pool).await;
    let check = answering(Ok(&["acme/shop"]));
    let now = soon();

    listing(&pool, Some(keyring()), &["gitlab.example"], check)
        .await
        .list(now)
        .await;

    let before = due_at(&pool, after(now, Duration::from_secs(599))).await;
    let then = due_at(&pool, after(now, Duration::from_secs(600))).await;
    assert_eq!((before, then), (0, 1));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn asks_again_after_a_minute_for_a_list_that_is_empty(pool: PgPool) {
    connection(&pool).await;
    let now = soon();

    listing(
        &pool,
        Some(keyring()),
        &["gitlab.example"],
        answering(Ok(&[])),
    )
    .await
    .list(now)
    .await;

    let before = due_at(&pool, after(now, Duration::from_secs(59))).await;
    let then = due_at(&pool, after(now, Duration::from_mins(1))).await;
    assert_eq!((before, then), (0, 1));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_the_last_list_when_the_forge_does_not_answer(pool: PgPool) {
    let created = connection(&pool).await;
    let now = soon();
    listing(
        &pool,
        Some(keyring()),
        &["gitlab.example"],
        answering(Ok(&["acme/shop"])),
    )
    .await
    .list(now)
    .await;
    let silent = answering(Err(CheckFailure::Unreachable("503".to_owned())));

    listing(&pool, Some(keyring()), &["gitlab.example"], silent)
        .await
        .list(after(now, LIST_EVERY))
        .await;

    assert_eq!(reached(&pool, created).await, ["acme/shop"]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn calls_no_gitlab_instance_the_operator_does_not_allow(pool: PgPool) {
    let created = connection(&pool).await;

    listing(&pool, Some(keyring()), &["other.example"], never_asked())
        .await
        .list(soon())
        .await;

    assert_eq!(reached(&pool, created).await, [""; 0]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn lists_nothing_without_a_key(pool: PgPool) {
    let created = connection(&pool).await;

    listing(&pool, None, &["gitlab.example"], never_asked())
        .await
        .list(soon())
        .await;

    assert_eq!(reached(&pool, created).await, [""; 0]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn attaches_nothing_from_the_last_list_once_the_forge_refuses_the_credential(pool: PgPool) {
    let (workspace, connection) = connection(&pool).await;
    let now = soon();
    let hosts = ["gitlab.example"];
    let listed = answering(Ok(&["acme/shop"]));
    listing(&pool, Some(keyring()), &hosts, listed)
        .await
        .list(now)
        .await;
    let refused = answering(Err(CheckFailure::Refused("401".to_owned())));
    listing(&pool, Some(keyring()), &hosts, refused)
        .await
        .list(after(now, LIST_EVERY))
        .await;

    let attached = Database::from_pool(pool.clone())
        .repositories()
        .attach(
            workspace,
            connection,
            domain::repository::Usage::Managed,
            &["acme/shop".to_owned()],
            after(now, LIST_EVERY),
        )
        .await;

    assert!(attached.is_err());
}
