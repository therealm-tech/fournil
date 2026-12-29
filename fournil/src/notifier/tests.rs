use domain::config::Component;
use domain::event::{Cause, DailyBudgetExceeded, EventId, NewEvent, Source, Spending};
use domain::repo::RepoRef;
use domain::repository::Usage;
use domain::run::Usd;
use domain::secret::Secret;
use domain::webhook::ChatKind;
use notifier_webhook::MockChat;
use sqlx::PgPool;
use store_postgres::testing::{as_component, attach};
use store_postgres::webhooks::NewWebhook;
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

use super::*;
use crate::testing::{OPENING, TestWorkspace, escalated, keyring, workspace};

/// Two hours before [`escalated`] happens.
const ATTACHED: &str = "2026-12-13T08:00:00Z";

fn url(slug: &str) -> String {
    format!("https://hooks.slack.com/services/{slug}")
}

async fn with_webhook(pool: &PgPool, slug: &str, url: &str) -> TestWorkspace {
    let created = workspace(pool, slug).await;
    let webhook = NewWebhook {
        name: "team",
        kind: ChatKind::Slack,
        url: &Secret::new(url),
        created_by: created.owner,
    };
    Database::from_pool(pool.clone())
        .webhooks()
        .create(OPENING.sealing_key(), created.id, webhook)
        .await
        .unwrap();
    created
}

async fn manage_shop(pool: &PgPool, workspace: TestWorkspace) {
    let shop = RepoRef::new("github.com", "acme/shop");
    let at = ATTACHED.parse().unwrap();
    attach(pool, workspace.id, &shop, Usage::Managed, at).await;
}

/// The notifier on the scheduler's own database role.
async fn notifier(
    pool: &PgPool,
    keyring: Option<Keyring>,
    chat: MockChat,
) -> WorkspaceNotifier<MockChat> {
    let database = Database::from_pool(as_component(pool, Component::Scheduler).await);
    WorkspaceNotifier::new(database, keyring, AllowedHosts::default(), chat)
}

/// A chat that takes one message, at `expected` alone.
fn taking_at(expected: String) -> MockChat {
    let mut chat = MockChat::new();
    chat.expect_post()
        .withf(move |_, url, _| url.expose() == expected)
        .times(1)
        .returning(|_, _, _| Box::pin(async { Ok(()) }));
    chat
}

fn untouched() -> MockChat {
    let mut chat = MockChat::new();
    chat.expect_post().never();
    chat
}

fn ticket_event() -> Event {
    escalated(42).stored(EventId::generate())
}

/// Once what `event` queued is posted.
async fn notified(notifier: &WorkspaceNotifier<MockChat>, event: &Event) -> PortResult<()> {
    let result = notifier.notify(event).await;
    notifier.finish().await;
    result
}

/// A chat that never answers `slow`, and hands over the other URLs it is given.
fn stuck_on(slow: String) -> (MockChat, UnboundedReceiver<String>) {
    let (sent, received) = unbounded_channel();
    let mut chat = MockChat::new();
    chat.expect_post().returning(move |_, url, _| {
        if url.expose() == slow {
            return Box::pin(std::future::pending());
        }
        sent.send(url.expose().to_owned()).unwrap();
        Box::pin(async { Ok(()) })
    });
    (chat, received)
}

fn spent_budget(workspace: TestWorkspace) -> Event {
    let exceeded = DailyBudgetExceeded {
        day: "2026-12-13".parse().unwrap(),
        workspace_id: workspace.id,
        budget_id: Uuid::nil(),
        budget_name: "small".into(),
        spending: Spending {
            spent_usd: Usd(10.0),
            limit_usd: Usd(10.0),
        },
    };
    let at = "2026-12-13T10:00:00Z".parse().unwrap();
    NewEvent::new(Source::Scheduler, at, &Cause::start(), exceeded).stored(EventId::generate())
}

async fn failure_of(pool: &PgPool, workspace: TestWorkspace) -> Option<String> {
    let webhooks = Database::from_pool(pool.clone()).webhooks();
    webhooks.list(workspace.id).await.unwrap().remove(0).failure
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn tells_of_a_ticket_only_the_workspace_that_manages_its_repository(pool: PgPool) {
    let acme = with_webhook(&pool, "acme", &url("acme")).await;
    with_webhook(&pool, "globex", &url("globex")).await;
    manage_shop(&pool, acme).await;
    let notifier = notifier(&pool, Some(keyring()), taking_at(url("acme"))).await;

    let result = notified(&notifier, &ticket_event()).await;

    assert!(result.is_ok(), "{result:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn tells_nobody_of_a_ticket_no_workspace_managed_then(pool: PgPool) {
    with_webhook(&pool, "acme", &url("acme")).await;
    let notifier = notifier(&pool, Some(keyring()), untouched()).await;

    let result = notified(&notifier, &ticket_event()).await;

    assert!(result.is_ok(), "{result:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn tells_of_a_spent_budget_the_workspace_it_names(pool: PgPool) {
    with_webhook(&pool, "acme", &url("acme")).await;
    let globex = with_webhook(&pool, "globex", &url("globex")).await;
    let notifier = notifier(&pool, Some(keyring()), taking_at(url("globex"))).await;

    let result = notified(&notifier, &spent_budget(globex)).await;

    assert!(result.is_ok(), "{result:?}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn shows_the_admins_why_a_message_did_not_go_through(pool: PgPool) {
    let acme = with_webhook(&pool, "acme", &url("acme")).await;
    manage_shop(&pool, acme).await;
    let mut chat = MockChat::new();
    chat.expect_post()
        .returning(|_, _, _| Box::pin(async { Err(PortError::Denied("answered 404".into())) }));
    let notifier = notifier(&pool, Some(keyring()), chat).await;

    notified(&notifier, &ticket_event()).await.unwrap();

    assert_eq!(
        failure_of(&pool, acme).await.as_deref(),
        Some("the chat no longer knows this webhook: it was revoked or deleted")
    );
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn posts_nothing_to_a_host_no_longer_allowed(pool: PgPool) {
    let acme = with_webhook(&pool, "acme", "https://chat.acme.example/hook").await;
    manage_shop(&pool, acme).await;
    let notifier = notifier(&pool, Some(keyring()), untouched()).await;

    notified(&notifier, &ticket_event()).await.unwrap();

    let failure = failure_of(&pool, acme).await.unwrap();
    assert!(failure.contains("does not allow"), "{failure}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn posts_nothing_without_the_key_that_opens_the_url(pool: PgPool) {
    let acme = with_webhook(&pool, "acme", &url("acme")).await;
    manage_shop(&pool, acme).await;
    let notifier = notifier(&pool, None, untouched()).await;

    notified(&notifier, &ticket_event()).await.unwrap();

    let failure = failure_of(&pool, acme).await.unwrap();
    assert!(failure.contains("does not open"), "{failure}");
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn holds_back_no_workspace_for_the_slow_webhook_of_another(pool: PgPool) {
    let acme = with_webhook(&pool, "acme", &url("acme")).await;
    let globex = with_webhook(&pool, "globex", &url("globex")).await;
    let (chat, mut posted) = stuck_on(url("acme"));
    let notifier = notifier(&pool, Some(keyring()), chat).await;
    for _ in 0..3 {
        notifier.notify(&spent_budget(acme)).await.unwrap();
    }

    notifier.notify(&spent_budget(globex)).await.unwrap();

    let told = tokio::time::timeout(Duration::from_secs(20), posted.recv()).await;
    assert_eq!(told, Ok(Some(url("globex"))));
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn queues_a_bounded_number_of_messages_for_slow_webhooks(pool: PgPool) {
    let acme = with_webhook(&pool, "acme", &url("acme")).await;
    let (chat, _posted) = stuck_on(url("acme"));
    let notifier = notifier(&pool, Some(keyring()), chat).await;

    for _ in 0..QUEUE + 5 {
        notifier.notify(&spent_budget(acme)).await.unwrap();
    }

    assert_eq!(notifier.queues()[&acme.id].len(), QUEUE);
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn posts_the_messages_queued_behind_another(pool: PgPool) {
    let acme = with_webhook(&pool, "acme", &url("acme")).await;
    let mut chat = MockChat::new();
    chat.expect_post()
        .times(3)
        .returning(|_, _, _| Box::pin(async { Ok(()) }));
    let notifier = notifier(&pool, Some(keyring()), chat).await;
    for _ in 0..3 {
        notifier.notify(&spent_budget(acme)).await.unwrap();
    }

    notifier.finish().await;

    assert!(notifier.queues().is_empty());
}
