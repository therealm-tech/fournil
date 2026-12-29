use domain::config::Component;
use domain::ticket::{Comment, Issue, IssueNumber, TicketId, TicketState};
use sqlx::PgPool;
use store_postgres::testing::as_component;
use store_postgres::ticket_requests::Waited;

use super::*;

mockall::mock! {
    Forge {}

    impl Tickets for Forge {
        fn tracked_issues(&self, repo: &RepoRef) -> impl Future<Output = PortResult<Vec<Issue>>> + Send;
        fn dependency(&self, target: &TicketId) -> impl Future<Output = PortResult<DependencyStatus>> + Send;
        fn set_state(&self, ticket: &TicketId, state: TicketState) -> impl Future<Output = PortResult<()>> + Send;
        fn comment(&self, ticket: &TicketId, body: &str) -> impl Future<Output = PortResult<Comment>> + Send;
        fn comments(&self, ticket: &TicketId, since: Option<jiff::Timestamp>) -> impl Future<Output = PortResult<Vec<Comment>>> + Send;
        fn close(&self, ticket: &TicketId) -> impl Future<Output = PortResult<()>> + Send;
        fn create(&self, draft: &TicketDraft) -> impl Future<Output = PortResult<TicketId>> + Send;
    }

    impl Holders for Forge {
        fn holder(&self, repo: &RepoRef) -> PortResult<Uuid>;
    }
}

mockall::mock! {
    Router {
        fn route(&self) -> MockForge;
    }
}

impl Routes for MockRouter {
    fn routed(&self) -> impl Future<Output = PortResult<impl Holders + Tickets>> + Send {
        std::future::ready(Ok(self.route()))
    }
}

const ACME: Uuid = Uuid::from_u128(1);

fn ticket(path: &str, issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github.com", path),
        issue: IssueNumber(issue),
    }
}

fn draft() -> TicketDraft {
    TicketDraft {
        repo: ticket("acme/shop", 1).repo,
        title: "Add a cart".into(),
        description: "Why.".into(),
        acceptance_criteria: vec!["it works".into()],
        depends_on: vec![ticket("acme/billing", 3)],
    }
}

/// A forge whose repositories all belong to `holder`, and whose one dependency gives `status`.
fn forge(holder: Uuid, status: fn() -> PortResult<DependencyStatus>) -> MockForge {
    let mut forge = MockForge::new();
    forge.expect_holder().returning(move |_| Ok(holder));
    forge
        .expect_dependency()
        .returning(move |_| Box::pin(async move { status() }));
    forge
}

#[tokio::test]
async fn opens_a_ticket_whose_dependency_is_open_or_merged() {
    for status in [(|| Ok(DependencyStatus::Open)) as fn() -> _, || {
        Ok(DependencyStatus::Merged)
    }] {
        let mut forge = forge(ACME, status);
        forge
            .expect_create()
            .times(1)
            .returning(|_| Box::pin(async { Ok(ticket("acme/shop", 12)) }));

        let opening = open(&forge, ACME, &draft()).await;

        let issue = IssueNumber(12);
        assert_eq!(opening, Opening::Opened { issue }, "{:?}", status());
    }
}

#[tokio::test]
async fn opens_nothing_when_a_dependency_was_closed_without_a_merge() {
    for status in [(|| Ok(DependencyStatus::Closed)) as fn() -> _, || {
        Ok(DependencyStatus::NotPlanned)
    }] {
        let forge = forge(ACME, status);

        let opening = open(&forge, ACME, &draft()).await;

        let dependency = ticket("acme/billing", 3);
        assert_eq!(
            opening,
            Opening::ClosedDependency { dependency },
            "{:?}",
            status()
        );
    }
}

#[tokio::test]
async fn opens_nothing_when_a_dependency_is_missing() {
    let forge = forge(ACME, || Err(PortError::NotFound("#3".into())));

    let opening = open(&forge, ACME, &draft()).await;

    let dependency = ticket("acme/billing", 3);
    assert_eq!(opening, Opening::MissingDependency { dependency });
}

#[tokio::test]
async fn never_uses_the_connection_of_another_workspace() {
    let mut forge = MockForge::new();
    forge.expect_holder().returning(|_| Ok(Uuid::from_u128(2)));

    let opening = open(&forge, ACME, &draft()).await;

    assert_eq!(opening, Opening::Denied);
}

#[tokio::test]
async fn reads_no_dependency_through_the_connection_of_another_workspace() {
    let mut forge = MockForge::new();
    forge.expect_holder().returning(|repo| {
        Ok(match repo.path.as_str() {
            "acme/shop" => ACME,
            _ => Uuid::from_u128(2),
        })
    });

    let opening = open(&forge, ACME, &draft()).await;

    assert_eq!(opening, Opening::Denied);
}

#[tokio::test]
async fn checks_the_text_again_before_it_calls_the_forge() {
    let mut smuggled = draft();
    smuggled.description = "Depends-on: acme/secret#1".into();

    let opening = open(&MockForge::new(), ACME, &smuggled).await;

    assert_eq!(opening, Opening::Denied);
}

#[tokio::test]
async fn says_whether_a_failing_forge_may_have_opened_the_issue() {
    let cases: [(fn() -> PortError, Opening); 3] = [
        (|| PortError::Denied("no".into()), Opening::Denied),
        (
            || PortError::RateLimited { retry_after: None },
            Opening::Unavailable,
        ),
        (
            || PortError::Transient("cut off".into()),
            Opening::Unconfirmed,
        ),
    ];
    for (error, expected) in cases {
        let mut forge = forge(ACME, || Ok(DependencyStatus::Open));
        forge
            .expect_create()
            .returning(move |_| Box::pin(async move { Err(error()) }));

        let opening = open(&forge, ACME, &draft()).await;

        assert_eq!(opening, expected, "{}", error());
    }
}

#[sqlx::test(migrator = "store_postgres::MIGRATOR")]
async fn answers_the_web_ui_until_it_is_stopped(pool: PgPool) {
    sqlx::query("INSERT INTO workspaces (id, slug, display_name, sensitive_paths) VALUES ($1, 'acme', 'Acme', '{}')")
        .bind(ACME)
        .execute(&pool)
        .await
        .unwrap();
    let ui = TicketRequests::new(as_component(&pool, Component::Ui).await);
    let publisher = TicketRequests::new(as_component(&pool, Component::Publisher).await);
    let mut router = MockRouter::new();
    router.expect_route().returning(|| {
        let mut forge = forge(ACME, || Ok(DependencyStatus::Open));
        forge
            .expect_create()
            .returning(|_| Box::pin(async { Ok(ticket("acme/shop", 12)) }));
        forge
    });
    let shutdown = CancellationToken::new();
    let asked = async {
        let waited = ui.open(ACME, &draft()).await;
        shutdown.cancel();
        waited
    };

    let filed = publisher.filed().await.unwrap();

    let ((), waited) = tokio::join!(serve(&publisher, filed, Arc::new(router), &shutdown), asked);

    let issue = IssueNumber(12);
    assert_eq!(waited.unwrap(), Waited::Ended(Opening::Opened { issue }));
}
