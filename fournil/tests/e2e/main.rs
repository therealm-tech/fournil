//! `fournil standalone` against real forges and a real `pi`, ignored by default: `task test:e2e`
//! runs them, one at a time. Each scenario walks a ticket through its lifecycle on a sandbox
//! repository, then removes what it created, failed or not.

mod config;
mod fournil;
mod github;
mod gitlab;
mod log;
mod sandbox;
mod workspace;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use domain::connection::ConnectionKind;

use crate::fournil::Fournil;
use crate::github::Github;
use crate::gitlab::Gitlab;
use crate::log::Log;
use crate::sandbox::{IssueView, PullState, Sandbox, wait_until};
use crate::workspace::Repository;

/// A ticket's way from `ready` to a merged pull request: agent runs, CI and a review.
const TICKET_DEADLINE: Duration = Duration::from_mins(45);
/// An agent run or a CI run.
const STEP_DEADLINE: Duration = Duration::from_mins(20);

/// What every scenario starts from: an issue, and fournil running.
struct Ticket<S> {
    sandbox: Arc<S>,
    fournil: Arc<Fournil>,
    issue: u64,
    /// The issue as the events name it.
    id: domain::event::Ticket,
}

impl<S: Sandbox> Ticket<S> {
    /// Fails the scenario when the ticket waits on a question nobody will answer, was handed to
    /// a human, or fournil died.
    async fn watch(&self) -> IssueView {
        let issue = self.observe().await;
        assert_ne!(
            issue.state(),
            Some("waiting-user"),
            "the ticket asks: {:?}",
            self.fournil.log().await.questions(&self.id)
        );
        issue
    }

    /// Fails the scenario when the ticket was handed to a human, or fournil died.
    async fn observe(&self) -> IssueView {
        let log = self.alive().await;
        let issue = self.sandbox.issue(self.issue).await;
        assert_ne!(
            issue.state(),
            Some("needs-human"),
            "the ticket needs a human: {:?}",
            log.escalations(&self.id)
        );
        issue
    }

    /// Fails the scenario when fournil died or its runs keep crashing.
    async fn alive(&self) -> Log {
        self.fournil.assert_running().await;
        let log = self.fournil.log().await;
        let crashes = log.crashes();
        assert!(crashes.len() < 2, "the runs keep crashing: {crashes:#?}");
        log
    }

    async fn wait_until_moved(&self, from: &str, to: &str, what: &str, limit: Duration) {
        wait_until(what, limit, || async move {
            self.watch().await;
            self.fournil
                .log()
                .await
                .moved(&self.id, from, to)
                .then_some(())
        })
        .await;
    }
}

/// A suffix no earlier run used.
fn unique() -> String {
    jiff::Timestamp::now().as_millisecond().to_string()
}

/// Sets up the ticket, runs `scenario` on it, then stops fournil and cleans the sandbox up,
/// whether the scenario passed or not.
async fn scenario<S, Fut>(
    sandbox: S,
    repository: Repository,
    title: &str,
    body: &str,
    run: impl FnOnce(Ticket<S>) -> Fut,
) where
    S: Sandbox,
    Fut: Future<Output = ()> + Send + 'static,
{
    let dir = tempfile::tempdir().unwrap();
    let secrets = tempfile::tempdir().unwrap();
    let sandbox = Arc::new(sandbox);
    let reach = sandbox.reach();
    let suffix = unique();
    let issue = sandbox
        .create_issue(
            &format!("{title} ({suffix})"),
            &body.replace("{suffix}", &suffix),
        )
        .await;
    let config = config::operator(
        dir.path().join("state"),
        secrets.path().join("credentials.pem"),
        (reach.kind == ConnectionKind::GitlabToken).then(|| reach.repo.forge.0.clone()),
    );
    workspace::seed(&config, &reach, repository, &suffix).await;
    let fournil = Arc::new(Fournil::start(dir.path(), &config).await);
    let ticket = Ticket {
        sandbox: Arc::clone(&sandbox),
        fournil: Arc::clone(&fournil),
        issue,
        id: reach.ticket(issue),
    };
    sandbox.add_label(issue, "fournil::ready").await;

    let outcome = tokio::spawn(run(ticket)).await;

    let stopped = fournil.stop().await;
    sandbox.clean_up().await;
    if outcome.is_err() || !stopped.is_some_and(|s| s.success()) {
        let kept = dir.keep();
        eprintln!("fournil's state and log are kept in {}", kept.display());
    }
    if let Err(error) = outcome {
        std::panic::resume_unwind(error.into_panic());
    }
    assert!(
        stopped.is_some_and(|s| s.success()),
        "fournil did not stop cleanly once asked: {stopped:?}"
    );
}

const MARKER_TICKET: &str = include_str!("tickets/marker.md");

/// The ticket goes through the spec check, the author, CI and the reviewer, then merges and
/// closes its issue.
async fn merges_a_ticket<S: Sandbox>(ticket: Ticket<S>) {
    let ticket = &ticket;
    let branch = &format!("fournil/{}", ticket.issue);
    let pull = wait_until("the pull request", TICKET_DEADLINE, || async move {
        ticket.watch().await;
        ticket.sandbox.pull_request(branch).await
    })
    .await;

    wait_until(
        "the pull request to merge",
        TICKET_DEADLINE,
        || async move {
            let issue = ticket.watch().await;
            let state = ticket.sandbox.pull_request(branch).await.map(|p| p.state);
            if state == Some(PullState::Merged) {
                return Some(());
            }
            // A repository whose rules fournil's auto-merge cannot meet waits for a person, whom
            // the test stands for.
            if issue.state() == Some("awaiting-merge") {
                ticket.sandbox.try_merge(pull.number).await;
            }
            None
        },
    )
    .await;
    let log = ticket.fournil.log().await;
    let verdicts = log.verdicts(&ticket.id);
    assert!(
        verdicts.iter().any(|v| v.pull_request == pull.number),
        "no verdict posted on the pull request: {verdicts:?}"
    );

    wait_until("the issue to close", STEP_DEADLINE, || async move {
        (!ticket.watch().await.open).then_some(())
    })
    .await;
}

const RED_CI_TICKET: &str = include_str!("tickets/red-ci.md");

/// CI sets `CI`, the agent's workspace does not: the test the ticket asks for passes for the
/// author and fails in CI, which fournil sends back to the author with the failing logs.
async fn sends_a_red_ci_back_to_the_author<S: Sandbox>(ticket: Ticket<S>) {
    ticket
        .wait_until_moved(
            "publishing",
            "ci",
            "the pull request to reach CI",
            TICKET_DEADLINE,
        )
        .await;
    ticket
        .wait_until_moved(
            "ci",
            "running",
            "the red CI to go back to the author",
            STEP_DEADLINE,
        )
        .await;
    ticket.sandbox.remove_labels(ticket.issue).await;
}

const QUESTION_TICKET: &str = include_str!("tickets/question.md");

/// The spec check asks for what the ticket leaves out; the reply resumes the ticket.
async fn resumes_a_question_with_the_reply<S: Sandbox>(ticket: Ticket<S>) {
    let ticket = &ticket;
    // The label moves before the questions are logged and commented, within the same tick.
    wait_until("the questions", STEP_DEADLINE, || async move {
        let asked = ticket.observe().await.state() == Some("waiting-user")
            && !ticket.fournil.log().await.questions(&ticket.id).is_empty()
            && !ticket.sandbox.comments(ticket.issue).await.is_empty();
        asked.then_some(())
    })
    .await;

    ticket
        .sandbox
        .comment(ticket.issue, "The codename is `brioche`.")
        .await;

    wait_until("the reply to be taken", STEP_DEADLINE, || async move {
        ticket.observe().await;
        (!ticket.fournil.log().await.replies(&ticket.id).is_empty()).then_some(())
    })
    .await;
    ticket.sandbox.remove_labels(ticket.issue).await;
}

/// Merges the ticket's pull request once every gate passes.
const AUTO_MERGED: Repository = Repository { auto_merge: true };

/// Leaves the pull request to a person.
const MANUAL: Repository = Repository { auto_merge: false };

#[tokio::test]
#[ignore = "drives a real pi on a real forge: `task test:e2e`"]
async fn e2e_github_merges_a_ticket() {
    scenario(
        Github::from_env(),
        AUTO_MERGED,
        "Set the e2e marker",
        MARKER_TICKET,
        merges_a_ticket,
    )
    .await;
}

#[tokio::test]
#[ignore = "drives a real pi on a real forge: `task test:e2e`"]
async fn e2e_github_sends_a_red_ci_back_to_the_author() {
    scenario(
        Github::from_env(),
        MANUAL,
        "Add an outside-CI canary",
        RED_CI_TICKET,
        sends_a_red_ci_back_to_the_author,
    )
    .await;
}

#[tokio::test]
#[ignore = "drives a real pi on a real forge: `task test:e2e`"]
async fn e2e_github_resumes_a_question_with_the_reply() {
    scenario(
        Github::from_env(),
        MANUAL,
        "Set the codename",
        QUESTION_TICKET,
        resumes_a_question_with_the_reply,
    )
    .await;
}

#[tokio::test]
#[ignore = "drives a real pi on a real forge: `task test:e2e`"]
async fn e2e_gitlab_merges_a_ticket() {
    scenario(
        Gitlab::from_env(),
        AUTO_MERGED,
        "Set the e2e marker",
        MARKER_TICKET,
        merges_a_ticket,
    )
    .await;
}

#[tokio::test]
#[ignore = "drives a real pi on a real forge: `task test:e2e`"]
async fn e2e_gitlab_sends_a_red_ci_back_to_the_author() {
    scenario(
        Gitlab::from_env(),
        MANUAL,
        "Add an outside-CI canary",
        RED_CI_TICKET,
        sends_a_red_ci_back_to_the_author,
    )
    .await;
}

#[tokio::test]
#[ignore = "drives a real pi on a real forge: `task test:e2e`"]
async fn e2e_gitlab_resumes_a_question_with_the_reply() {
    scenario(
        Gitlab::from_env(),
        MANUAL,
        "Set the codename",
        QUESTION_TICKET,
        resumes_a_question_with_the_reply,
    )
    .await;
}
