use domain::config::Component;
use domain::repo::RepoRef;
use domain::ticket::IssueNumber;

use super::*;
use crate::providers::tests::workspace;
use crate::testing::as_component;

const SHORT: Duration = Duration::from_millis(50);

fn draft(title: &str) -> TicketDraft {
    TicketDraft {
        repo: RepoRef::new("github.com", "acme/shop"),
        title: title.into(),
        description: "Why.".into(),
        acceptance_criteria: vec!["it works".into()],
        depends_on: vec![],
    }
}

fn opened(issue: u64) -> Opening {
    Opening::Opened {
        issue: IssueNumber(issue),
    }
}

/// The requests as the web UI's role reaches them, and as the publisher's does.
async fn requests(pool: &PgPool) -> (TicketRequests, TicketRequests) {
    let ui = as_component(pool, Component::Ui).await;
    let publisher = as_component(pool, Component::Publisher).await;
    (TicketRequests::new(ui), TicketRequests::new(publisher))
}

async fn file(ui: &TicketRequests, workspace: Uuid, draft: &TicketDraft) -> Uuid {
    let id = Uuid::now_v7();
    sqlx::query(include_str!("../../queries/ticket_requests/file.sql"))
        .bind(id)
        .bind(workspace)
        .bind(serde_json::to_value(draft).unwrap())
        .execute(&ui.pool)
        .await
        .unwrap();
    id
}

async fn left(pool: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM ticket_requests")
        .fetch_one(pool)
        .await
        .unwrap()
}

#[sqlx::test]
async fn answers_what_the_publisher_did_and_keeps_nothing(pool: PgPool) {
    let (ui, publisher) = requests(&pool).await;
    let (acme, _) = workspace(&pool, "acme").await;
    let asked = draft("Add a cart");
    let publishing = async {
        loop {
            if let Some(claimed) = publisher.claim().await.unwrap() {
                publisher.finish(claimed.id, &opened(12)).await.unwrap();
                break claimed;
            }
            tokio::time::sleep(SHORT).await;
        }
    };

    let (waited, claimed) = tokio::join!(ui.open(acme, &asked), publishing);

    assert_eq!(waited.unwrap(), Waited::Ended(opened(12)));
    assert_eq!((claimed.workspace, claimed.draft), (acme, asked));
    assert_eq!(left(&pool).await, 0);
}

#[sqlx::test]
async fn withdraws_a_request_no_publisher_takes(pool: PgPool) {
    let (ui, publisher) = requests(&pool).await;
    let (acme, _) = workspace(&pool, "acme").await;
    let id = file(&ui, acme, &draft("Add a cart")).await;

    let waited = ui.wait(id, SHORT, SHORT).await.unwrap();

    assert_eq!(waited, Waited::NotPickedUp);
    assert_eq!(publisher.claim().await.unwrap(), None);
}

#[sqlx::test]
async fn leaves_unconfirmed_a_request_whose_publisher_never_answers(pool: PgPool) {
    let (ui, publisher) = requests(&pool).await;
    let (acme, _) = workspace(&pool, "acme").await;
    let id = file(&ui, acme, &draft("Add a cart")).await;
    publisher.claim().await.unwrap().unwrap();

    let waited = ui.wait(id, SHORT, SHORT).await.unwrap();

    assert_eq!(waited, Waited::Ended(Opening::Unconfirmed));
}

#[sqlx::test]
async fn never_starts_a_request_twice(pool: PgPool) {
    let (ui, publisher) = requests(&pool).await;
    let (acme, _) = workspace(&pool, "acme").await;
    file(&ui, acme, &draft("Add a cart")).await;
    publisher.claim().await.unwrap().unwrap();
    // Long after its publisher died.
    sqlx::query("UPDATE ticket_requests SET started_at = now() - INTERVAL '10 minutes'")
        .execute(&pool)
        .await
        .unwrap();

    let again = publisher.claim().await.unwrap();

    assert_eq!(again, None);
}

#[sqlx::test]
async fn starts_no_request_nobody_waits_for_any_more(pool: PgPool) {
    let (ui, publisher) = requests(&pool).await;
    let (acme, _) = workspace(&pool, "acme").await;
    file(&ui, acme, &draft("Add a cart")).await;
    sqlx::query("UPDATE ticket_requests SET filed_at = now() - INTERVAL '1 minute'")
        .execute(&pool)
        .await
        .unwrap();

    let claimed = publisher.claim().await.unwrap();

    assert_eq!(claimed, None);
}

#[sqlx::test]
async fn serves_another_workspace_while_one_has_a_ticket_under_way(pool: PgPool) {
    let (ui, publisher) = requests(&pool).await;
    let (acme, _) = workspace(&pool, "acme").await;
    let (labs, _) = workspace(&pool, "labs").await;
    for (workspace, title) in [(acme, "one"), (acme, "two"), (labs, "three")] {
        file(&ui, workspace, &draft(title)).await;
    }
    publisher.claim().await.unwrap().unwrap();

    let next = publisher.claim().await.unwrap().unwrap();

    assert_eq!((next.workspace, next.draft.title), (labs, "three".into()));
    assert_eq!(publisher.claim().await.unwrap(), None);
}

#[sqlx::test]
async fn forgets_the_requests_of_an_hour_ago(pool: PgPool) {
    let (ui, publisher) = requests(&pool).await;
    let (acme, _) = workspace(&pool, "acme").await;
    file(&ui, acme, &draft("old")).await;
    sqlx::query("UPDATE ticket_requests SET filed_at = now() - INTERVAL '2 hours'")
        .execute(&pool)
        .await
        .unwrap();
    file(&ui, acme, &draft("new")).await;

    publisher.forget_old().await.unwrap();

    assert_eq!(left(&pool).await, 1);
}

#[sqlx::test]
async fn lets_the_web_ui_answer_no_request_itself(pool: PgPool) {
    let (ui, _) = requests(&pool).await;
    let (acme, _) = workspace(&pool, "acme").await;
    let id = file(&ui, acme, &draft("Add a cart")).await;

    let finished = ui.finish(id, &opened(1)).await;

    assert!(finished.is_err());
}
