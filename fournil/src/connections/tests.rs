use std::sync::{Arc, LazyLock, Mutex};

use domain::config::Component;
use domain::connection::{CredentialFacts, MockConnectionCheck};
use domain::event::{EventId, EventKind};
use domain::ports::event_log::MockEventLog;
use domain::secret::Secret;
use sqlx::PgPool;
use store_postgres::Database;
use store_postgres::connections::{Connection, NewConnection};
use store_postgres::credentials::OpeningKey;
use uuid::Uuid;

use super::*;

const HASH: &str =
    "$argon2id$v=19$m=19456,t=2,p=1$c2FsdHNhbHQ$aGFzaGhhc2hoYXNoaGFzaGhhc2hoYXNoaGFzaGhhc2g";
const GITLAB: &str = "https://gitlab.example";
const TOKEN: &str = "glpat-secret";

static OPENING: LazyLock<OpeningKey> = LazyLock::new(OpeningKey::generate);

fn keyring() -> Keyring {
    Keyring::new(OPENING.clone(), Vec::new(), None)
}

fn at(text: &str) -> jiff::Timestamp {
    text.parse().unwrap()
}

fn facts(account: &str, expires_at: Option<&str>) -> CredentialFacts {
    CredentialFacts {
        account: account.to_owned(),
        scopes: vec!["api".to_owned()],
        expires_at: expires_at.map(at),
    }
}

fn hosts() -> AllowedHosts {
    AllowedHosts(vec!["gitlab.example".to_owned()])
}

/// A GitLab connection of the workspace `acme`, checked at noon on 2026-12-20.
async fn connection(pool: &PgPool, expires_at: Option<&str>) -> (Uuid, Connection) {
    let database = Database::from_pool(pool.clone());
    let owner = database
        .accounts()
        .make_super_admin("root@acme.example", HASH, false)
        .await
        .unwrap()
        .user
        .id;
    let workspace = database
        .workspaces()
        .create("acme", "Acme", owner)
        .await
        .unwrap()
        .id;
    let connection = database
        .connections()
        .create(
            OPENING.sealing_key(),
            workspace,
            NewConnection {
                name: "GitLab",
                kind: ConnectionKind::GitlabToken,
                url: GITLAB,
                app: None,
                credential: &Secret::new(TOKEN),
                facts: &facts("project_7_bot", expires_at),
                checked_at: at("2026-12-20T12:00:00Z"),
                unusable_reason: None,
                created_by: owner,
            },
        )
        .await
        .unwrap();
    (workspace, connection)
}

async fn reread(pool: &PgPool, workspace: Uuid, id: Uuid) -> Connection {
    ForgeConnections::new(pool.clone())
        .connection(workspace, id)
        .await
        .unwrap()
        .unwrap()
}

fn answering(answer: Result<CredentialFacts, CheckFailure>) -> MockConnectionCheck {
    let mut check = MockConnectionCheck::new();
    check
        .expect_check()
        .withf(|kind, url, _, token| {
            *kind == ConnectionKind::GitlabToken && url == GITLAB && token.expose() == TOKEN
        })
        .returning(move |_, _, _, _| {
            let answer = answer.clone();
            Box::pin(async move { answer })
        });
    check
}

fn silent_log() -> MockEventLog {
    let mut log = MockEventLog::new();
    log.expect_append().never();
    log
}

/// A log that keeps what it is given.
fn recording_log() -> (MockEventLog, Arc<Mutex<Vec<EventKind>>>) {
    let appended = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&appended);
    let mut log = MockEventLog::new();
    log.expect_append().returning(move |event| {
        kept.lock().unwrap().push(event.kind.clone());
        Box::pin(async { Ok(EventId::generate()) })
    });
    (log, appended)
}

/// The watch, as the scheduler's role reaches `pool`.
async fn watch<C: ConnectionCheck, L: EventLog>(
    pool: &PgPool,
    keyring: Option<Keyring>,
    check: C,
    log: L,
) -> ConnectionWatch<C, L> {
    let pool = store_postgres::testing::as_component(pool, Component::Scheduler).await;
    ConnectionWatch::new(ForgeConnections::new(pool), keyring, hosts(), check, log)
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn records_what_the_forge_now_says_of_a_credential_checked_an_hour_ago(pool: PgPool) {
    let (workspace, created) = connection(&pool, None).await;
    let check = answering(Ok(facts("renamed_bot", None)));

    watch(&pool, Some(keyring()), check, silent_log())
        .await
        .watch(at("2026-12-20T13:00:01Z"))
        .await;

    let checked = reread(&pool, workspace, created.id).await;
    assert_eq!(
        (checked.account.as_str(), checked.checked_at),
        ("renamed_bot", at("2026-12-20T13:00:01Z"))
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn leaves_a_credential_checked_within_the_hour(pool: PgPool) {
    connection(&pool, None).await;
    let mut check = MockConnectionCheck::new();
    check.expect_check().never();

    watch(&pool, Some(keyring()), check, silent_log())
        .await
        .watch(at("2026-12-20T12:59:00Z"))
        .await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn marks_unusable_a_credential_the_forge_refuses(pool: PgPool) {
    let (workspace, created) = connection(&pool, None).await;
    let check = answering(Err(CheckFailure::Refused(
        "GitLab refused this token".to_owned(),
    )));

    watch(&pool, Some(keyring()), check, silent_log())
        .await
        .watch(at("2026-12-20T14:00:00Z"))
        .await;

    let checked = reread(&pool, workspace, created.id).await;
    assert_eq!(
        checked.unusable_reason.as_deref(),
        Some("GitLab refused this token")
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn keeps_a_credential_usable_when_the_forge_does_not_answer(pool: PgPool) {
    let (workspace, created) = connection(&pool, None).await;
    let check = answering(Err(CheckFailure::Unreachable(
        "GitLab answered 503".to_owned(),
    )));

    watch(&pool, Some(keyring()), check, silent_log())
        .await
        .watch(at("2026-12-20T14:00:00Z"))
        .await;

    let checked = reread(&pool, workspace, created.id).await;
    assert_eq!(
        (checked.unusable_reason, checked.checked_at),
        (None, at("2026-12-20T14:00:00Z"))
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn calls_no_gitlab_instance_the_operator_no_longer_allows(pool: PgPool) {
    let (workspace, created) = connection(&pool, None).await;
    let mut check = MockConnectionCheck::new();
    check.expect_check().never();
    let watch = ConnectionWatch::new(
        ForgeConnections::new(pool.clone()),
        Some(keyring()),
        AllowedHosts(vec!["*.other.example".to_owned()]),
        check,
        silent_log(),
    );

    watch.watch(at("2026-12-20T14:00:00Z")).await;

    let checked = reread(&pool, workspace, created.id).await;
    assert!(
        checked
            .unusable_reason
            .is_some_and(|r| r.contains("no longer allows")),
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn marks_unusable_a_credential_the_key_no_longer_opens(pool: PgPool) {
    let (workspace, created) = connection(&pool, None).await;
    let mut check = MockConnectionCheck::new();
    check.expect_check().never();
    let other = Keyring::new(OpeningKey::generate(), Vec::new(), None);

    watch(&pool, Some(other), check, silent_log())
        .await
        .watch(at("2026-12-20T14:00:00Z"))
        .await;

    let checked = reread(&pool, workspace, created.id).await;
    assert!(checked.unusable_reason.is_some_and(|r| r.contains("key")));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn checks_with_the_current_key_a_credential_a_previous_key_sealed(pool: PgPool) {
    let (workspace, created) = connection(&pool, None).await;
    let check = answering(Ok(facts("renamed_bot", None)));
    let rotated = Keyring::new(OpeningKey::generate(), vec![OPENING.clone()], None);

    watch(&pool, Some(rotated), check, silent_log())
        .await
        .watch(at("2026-12-20T14:00:00Z"))
        .await;

    let checked = reread(&pool, workspace, created.id).await;
    assert_eq!(
        (checked.account.as_str(), checked.unusable_reason),
        ("renamed_bot", None)
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn checks_nothing_without_a_key(pool: PgPool) {
    connection(&pool, None).await;
    let mut check = MockConnectionCheck::new();
    check.expect_check().never();

    watch(&pool, None, check, silent_log())
        .await
        .watch(at("2026-12-20T14:00:00Z"))
        .await;
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn warns_14_days_before_the_expiry_without_the_credential(pool: PgPool) {
    let (workspace, created) = connection(&pool, Some("2027-01-03T12:00:00Z")).await;
    let (log, appended) = recording_log();

    watch(&pool, None, MockConnectionCheck::new(), log)
        .await
        .watch(at("2026-12-20T12:30:00Z"))
        .await;

    let appended = appended.lock().unwrap();
    assert_eq!(
        *appended,
        [EventKind::ConnectionExpiring(ConnectionExpiring {
            workspace_id: workspace,
            workspace_slug: "acme".to_owned(),
            connection_id: created.id,
            connection_name: "GitLab".to_owned(),
            forge_url: GITLAB.to_owned(),
            account: "project_7_bot".to_owned(),
            expires_at: at("2027-01-03T12:00:00Z"),
            days: 14,
        })]
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn gives_each_warning_once(pool: PgPool) {
    connection(&pool, Some("2027-01-03T12:00:00Z")).await;
    let (log, appended) = recording_log();
    let watch = watch(&pool, None, MockConnectionCheck::new(), log).await;
    watch.watch(at("2026-12-20T12:30:00Z")).await;

    watch.watch(at("2026-12-20T12:40:00Z")).await;

    assert_eq!(appended.lock().unwrap().len(), 1);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn warns_again_3_days_before_the_expiry(pool: PgPool) {
    connection(&pool, Some("2027-01-03T12:00:00Z")).await;
    let (log, appended) = recording_log();
    let watch = watch(&pool, None, MockConnectionCheck::new(), log).await;
    watch.watch(at("2026-12-20T12:30:00Z")).await;

    watch.watch(at("2026-12-31T13:00:00Z")).await;

    let days: Vec<_> = appended
        .lock()
        .unwrap()
        .iter()
        .filter_map(|kind| match kind {
            EventKind::ConnectionExpiring(expiring) => Some(expiring.days),
            _ => None,
        })
        .collect();
    assert_eq!(days, [14, 3]);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn moves_on_from_a_forge_that_does_not_answer_in_time(pool: PgPool) {
    let (workspace, created) = connection(&pool, None).await;
    let mut check = MockConnectionCheck::new();
    check
        .expect_check()
        .returning(|_, _, _, _| Box::pin(std::future::pending()));
    let watch = watch(&pool, Some(keyring()), check, silent_log())
        .await
        .with_timeout(std::time::Duration::from_millis(50));

    watch.watch(at("2026-12-20T14:00:00Z")).await;

    let checked = reread(&pool, workspace, created.id).await;
    assert_eq!(
        (checked.unusable_reason, checked.checked_at),
        (None, at("2026-12-20T14:00:00Z"))
    );
}
