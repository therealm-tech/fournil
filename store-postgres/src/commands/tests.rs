use domain::command::{Changes, UnderReview};
use domain::config::Component;
use domain::ports::forge::PullRequestId;
use domain::run::{CommitId, RunId};

use super::*;
use crate::testing::as_component;

fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: RepoRef::new("github.com", "acme/shop"),
        issue: IssueNumber(issue),
    }
}

fn head() -> CommitId {
    CommitId("tip".into())
}

fn changes() -> Command {
    Command::Changes { head: head() }
}

fn publish() -> Command {
    Command::Publish {
        run: RunId("r1".into()),
        title: "Add a cart".into(),
    }
}

fn pull_request() -> PullRequestId {
    PullRequestId {
        repo: ticket(1).repo,
        number: 100,
    }
}

fn turn_off() -> Command {
    Command::DisableAutoMerge {
        pull_request: pull_request(),
    }
}

fn turn_on() -> Command {
    Command::EnableAutoMerge {
        pull_request: pull_request(),
        head: head(),
    }
}

/// The queue as the scheduler's role reaches it, and as the publisher's does.
async fn queues(pool: &PgPool) -> (Commands, Commands) {
    let scheduler = as_component(pool, Component::Scheduler).await;
    let publisher = as_component(pool, Component::Publisher).await;
    (Commands::new(scheduler), Commands::new(publisher))
}

async fn ask(scheduler: &Commands, ticket: &TicketId, command: &Command) -> PortResult<Answer> {
    scheduler
        .ask(Uuid::nil(), ticket, command, &Cause::start(), true)
        .await
}

async fn claimed(publisher: &Commands) -> Claim {
    publisher
        .claim(&[])
        .await
        .unwrap()
        .expect("a command to do")
}

#[sqlx::test]
async fn gives_a_publisher_the_command_the_scheduler_filed(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    let cause = Cause::start();
    scheduler
        .ask(Uuid::nil(), &ticket(1), &publish(), &cause, true)
        .await
        .unwrap();

    let claim = claimed(&publisher).await;

    assert_eq!(
        (claim.workspace, &claim.ticket, &claim.command, &claim.cause),
        (Uuid::nil(), &ticket(1), &publish(), &cause)
    );
}

#[sqlx::test]
async fn files_a_command_asked_twice_once(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    claimed(&publisher)
        .await
        .finish(Ok(Report::Done))
        .await
        .unwrap();

    let next = publisher.claim(&[]).await.unwrap();

    assert!(next.is_none(), "{next:?}");
}

#[sqlx::test]
async fn gives_the_scheduler_the_report(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let report = Report::Measured(Changes {
        head: head(),
        files: vec!["cart.rs".into()],
    });
    let claim = claimed(&publisher).await;
    claim.finish(Ok(report.clone())).await.unwrap();

    let answer = ask(&scheduler, &ticket(1), &changes()).await.unwrap();

    assert_eq!(answer, Answer::Done(report));
}

#[sqlx::test]
async fn tells_the_scheduler_why_a_command_failed(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let claim = claimed(&publisher).await;
    claim.finish(Err("no such\0 branch".into())).await.unwrap();

    let answer = ask(&scheduler, &ticket(1), &changes()).await;

    let error = answer.unwrap_err().to_string();
    assert!(error.contains("no such\u{FFFD} branch"), "{error}");
}

#[sqlx::test]
async fn never_gives_two_commands_of_one_ticket_at_once(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &publish()).await.unwrap();
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let first = claimed(&publisher).await;

    let second = publisher.claim(&[]).await.unwrap();

    assert_eq!(first.command, publish());
    assert!(second.is_none(), "{second:?}");
}

#[sqlx::test]
async fn gives_a_ticket_s_next_command_once_the_one_before_ended(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &publish()).await.unwrap();
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let first = claimed(&publisher).await;
    first.finish(Ok(Report::Done)).await.unwrap();

    let second = claimed(&publisher).await;

    assert_eq!(second.command, changes());
}

#[sqlx::test]
async fn gives_the_commands_of_two_tickets_at_once(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    ask(&scheduler, &ticket(2), &changes()).await.unwrap();
    let _first = claimed(&publisher).await;

    let second = claimed(&publisher).await;

    assert_eq!(second.ticket, ticket(2));
}

#[sqlx::test]
async fn gives_the_command_of_a_publisher_that_died_to_another(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let dead = claimed(&publisher).await;
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE state = 'idle in transaction' AND datname = current_database()",
    )
    .execute(&pool)
    .await
    .unwrap();
    let other = Commands::new(as_component(&pool, Component::Publisher).await);

    let claim = claimed(&other).await;

    assert_eq!(claim.command, dead.command);
}

#[sqlx::test]
async fn drops_the_work_once_the_command_is_no_longer_its_own(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let mut claim = claimed(&publisher).await;
    sqlx::query(
        "SELECT pg_terminate_backend(pid) FROM pg_stat_activity \
         WHERE state = 'idle in transaction' AND datname = current_database()",
    )
    .execute(&pool)
    .await
    .unwrap();

    let held = claim.hold(std::future::pending::<()>()).await;

    assert_eq!(held, None);
}

#[sqlx::test]
async fn withdraws_a_command_the_scheduler_no_longer_wants(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &publish()).await.unwrap();
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    scheduler.settle(&ticket(1), &[changes()]).await.unwrap();

    let claim = claimed(&publisher).await;

    assert_eq!(claim.command, changes());
}

#[sqlx::test]
async fn leaves_a_command_under_way_to_its_publisher(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let claim = claimed(&publisher).await;

    scheduler.settle(&ticket(1), &[]).await.unwrap();

    assert!(claim.finish(Ok(Report::Done)).await.is_ok());
    assert_eq!(
        scheduler.tickets().await.unwrap(),
        [(Uuid::nil(), ticket(1))]
    );
}

#[sqlx::test]
async fn gives_no_workspace_the_report_another_one_asked_for(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let claim = claimed(&publisher).await;
    claim.finish(Ok(Report::Done)).await.unwrap();
    let other = Uuid::from_u128(2);

    let answer = scheduler
        .ask(other, &ticket(1), &changes(), &Cause::start(), true)
        .await;

    assert_eq!(answer.unwrap(), Answer::Waiting);
}

#[sqlx::test]
async fn turns_auto_merge_on_only_once_the_turn_off_is_settled(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &turn_off()).await.unwrap();
    let off = claimed(&publisher).await;
    off.finish(Ok(Report::Done)).await.unwrap();
    ask(&scheduler, &ticket(1), &turn_on()).await.unwrap();
    let too_early = publisher.claim(&[]).await.unwrap();
    scheduler.settle(&ticket(1), &[turn_on()]).await.unwrap();
    ask(&scheduler, &ticket(1), &turn_on()).await.unwrap();

    let claim = claimed(&publisher).await;

    assert!(too_early.is_none(), "{too_early:?}");
    assert_eq!(claim.command, turn_on());
}

#[sqlx::test]
async fn fails_a_command_whose_report_is_too_large(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let report = Report::Read(UnderReview {
        head: head(),
        diff: "a".repeat(MAX_REPORT),
    });
    claimed(&publisher).await.finish(Ok(report)).await.unwrap();

    let answer = ask(&scheduler, &ticket(1), &changes()).await;

    assert!(answer.is_err(), "{answer:?}");
}

#[sqlx::test]
async fn fails_a_command_this_build_cannot_read_and_goes_on(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    ask(&scheduler, &ticket(2), &changes()).await.unwrap();
    sqlx::query("UPDATE publisher_commands SET command = '{\"do\": \"fly\"}' WHERE issue = 1")
        .execute(&pool)
        .await
        .unwrap();

    let claim = claimed(&publisher).await;

    assert_eq!(claim.ticket, ticket(2));
    assert!(ask(&scheduler, &ticket(1), &changes()).await.is_err());
}

#[sqlx::test]
async fn keeps_a_publisher_from_filing_a_command(pool: PgPool) {
    let (_, publisher) = queues(&pool).await;

    let filed = ask(&publisher, &ticket(1), &turn_on()).await;

    assert!(filed.is_err(), "{filed:?}");
}

#[sqlx::test]
async fn wakes_who_waits_for_a_report(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    let mut reported = scheduler.reported().await.unwrap();
    let claim = claimed(&publisher).await;
    claim.finish(Ok(Report::Done)).await.unwrap();

    let woken = reported.wait().await;

    assert!(woken);
}

#[sqlx::test]
async fn passes_over_the_repositories_that_are_busy(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    let mut other = ticket(2);
    other.repo = RepoRef::new("github.com", "acme/billing");
    ask(&scheduler, &ticket(1), &changes()).await.unwrap();
    ask(&scheduler, &other, &changes()).await.unwrap();

    let claim = publisher.claim(&[ticket(1).repo]).await.unwrap();

    assert_eq!(claim.unwrap().ticket, other);
}

#[sqlx::test]
async fn turns_auto_merge_off_in_a_repository_that_is_busy(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    let disable = Command::DisableAutoMerge {
        pull_request: PullRequestId {
            repo: ticket(1).repo,
            number: 7,
        },
    };
    ask(&scheduler, &ticket(1), &disable).await.unwrap();

    let claim = publisher.claim(&[ticket(1).repo]).await.unwrap();

    assert_eq!(claim.unwrap().command, disable);
}

#[sqlx::test]
async fn keeps_what_uses_the_clone_from_a_repository_that_is_busy(pool: PgPool) {
    let (scheduler, publisher) = queues(&pool).await;
    let pull_request = PullRequestId {
        repo: ticket(1).repo,
        number: 7,
    };
    let head = CommitId("tip".into());
    let commands = [
        Command::Publish {
            run: RunId("a1".into()),
            title: "Add a cart".into(),
        },
        Command::Update {
            pull_request,
            head: head.clone(),
        },
        Command::Changes { head: head.clone() },
        Command::Review { head },
    ];
    for (issue, command) in (1..).zip(&commands) {
        ask(&scheduler, &ticket(issue), command).await.unwrap();
    }

    let claim = publisher.claim(&[ticket(1).repo]).await.unwrap();

    assert!(claim.is_none());
}
