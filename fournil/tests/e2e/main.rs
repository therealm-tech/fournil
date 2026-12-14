//! `fournil run` against real forges and a real `claude`, ignored by default: `task test:e2e`
//! runs them, one at a time. Each scenario walks a ticket through its lifecycle on a sandbox
//! repository, then removes what it created, failed or not.

mod fournil;
mod github;
mod gitlab;
mod sandbox;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use crate::fournil::{Fournil, Repository};
use crate::github::Github;
use crate::gitlab::Gitlab;
use crate::sandbox::{Deadline, IssueView, PullState, Sandbox};

/// A ticket's way from `ready` to a merged pull request: agent runs, CI and a review.
const TICKET_DEADLINE: Duration = Duration::from_mins(45);
/// An agent run or a CI run.
const STEP_DEADLINE: Duration = Duration::from_mins(20);

/// What every scenario starts from: a milestone, an issue in it, and fournil running.
struct Ticket<S> {
    sandbox: Arc<S>,
    fournil: Arc<Fournil>,
    issue: u64,
    /// The title of the issue's milestone.
    version: String,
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
            self.fournil.ticket_events("questions.posted", self.issue)
        );
        issue
    }

    /// Fails the scenario when the release is stuck, its runs keep crashing, or fournil died.
    async fn release_going(&self) {
        self.fournil.assert_running().await;
        let crashes = self.fournil.crashes();
        assert!(crashes.len() < 2, "the runs keep crashing: {crashes:#?}");
        let stuck: Vec<_> = self
            .fournil
            .events()
            .into_iter()
            .filter(|e| e["type"] == "tech.therealm.fournil.milestone.stuck")
            .collect();
        assert!(stuck.is_empty(), "the release is stuck: {stuck:?}");
    }

    /// Fails the scenario when the ticket was handed to a human, or fournil died.
    async fn observe(&self) -> IssueView {
        self.fournil.assert_running().await;
        let crashes = self.fournil.crashes();
        assert!(crashes.len() < 2, "the runs keep crashing: {crashes:#?}");
        let issue = self.sandbox.issue(self.issue).await;
        assert_ne!(
            issue.state(),
            Some("needs-human"),
            "the ticket needs a human: {:?}",
            self.fournil.ticket_events("ticket.escalated", self.issue)
        );
        issue
    }

    async fn wait_until_moved(&self, from: &str, to: &str, deadline: Deadline) {
        while !self.fournil.moved(self.issue, from, to) {
            self.watch().await;
            deadline.next().await;
        }
    }
}

/// A suffix no earlier run used, and a milestone version above any earlier one.
fn unique() -> (String, String) {
    let now = jiff::Timestamp::now();
    let minutes = now.as_second() / 60;
    (now.as_millisecond().to_string(), format!("0.{minutes}.0"))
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
    let forge = sandbox.forge(secrets.path());
    let (suffix, version) = unique();
    let milestone = sandbox.create_milestone(&version).await;
    let issue = sandbox
        .create_issue(
            &format!("{title} ({suffix})"),
            &body.replace("{suffix}", &suffix),
            milestone,
        )
        .await;
    let fournil = Arc::new(Fournil::start(dir.path(), &forge, &repository));
    let ticket = Ticket {
        sandbox: Arc::clone(&sandbox),
        fournil: Arc::clone(&fournil),
        issue,
        version,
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

const MARKER_TICKET: &str = "The module `fournil_sandbox/e2e.py` holds a single constant, \
`E2E_MARKER`. Create the module when it is missing, and set the constant to the string \
`\"{suffix}\"`.

## Acceptance criteria

- `fournil_sandbox/e2e.py` defines `E2E_MARKER = \"{suffix}\"`, with a module docstring, and \
nothing else.
- A test that checks the value of `E2E_MARKER`, when there is one, expects the new value.
- The existing tests still pass.";

/// The ticket goes through the spec check, the author, CI and the reviewer, then merges and
/// closes its issue; its milestone, complete, is then released.
async fn merges_and_releases_a_ticket<S: Sandbox>(ticket: Ticket<S>) {
    let branch = format!("fournil/{}", ticket.issue);
    let deadline = Deadline::new("the pull request", TICKET_DEADLINE);
    let pull = loop {
        ticket.watch().await;
        if let Some(pull) = ticket.sandbox.pull_request(&branch).await {
            break pull;
        }
        deadline.next().await;
    };

    let deadline = Deadline::new("the pull request to merge", TICKET_DEADLINE);
    loop {
        let issue = ticket.watch().await;
        let state = ticket.sandbox.pull_request(&branch).await.map(|p| p.state);
        if state == Some(PullState::Merged) {
            break;
        }
        // A repository whose rules fournil's auto-merge cannot meet waits for a person, whom
        // the test stands for.
        if issue.state() == Some("awaiting-merge") {
            ticket.sandbox.try_merge(pull.number).await;
        }
        deadline.next().await;
    }
    let verdicts = ticket.fournil.ticket_events("verdict.posted", ticket.issue);
    assert!(
        verdicts
            .iter()
            .any(|v| v["data"]["pullRequest"] == pull.number),
        "no verdict posted on the pull request: {verdicts:?}"
    );

    let deadline = Deadline::new("the issue to close", STEP_DEADLINE);
    while ticket.watch().await.open {
        deadline.next().await;
    }

    releases_the_milestone(&ticket, pull.number).await;
}

/// fournil closes the complete milestone and opens the releaser's pull request; once a person
/// merges it, fournil tags the version and publishes the release with a note citing `merged`.
async fn releases_the_milestone<S: Sandbox>(ticket: &Ticket<S>, merged: u64) {
    let branch = format!("fournil/release-{}", ticket.version);
    let deadline = Deadline::new("the release pull request", TICKET_DEADLINE);
    let release = loop {
        ticket.release_going().await;
        if let Some(pull) = ticket.sandbox.pull_request(&branch).await {
            break pull;
        }
        deadline.next().await;
    };

    let deadline = Deadline::new("the release pull request to merge", TICKET_DEADLINE);
    while ticket.sandbox.pull_request(&branch).await.map(|p| p.state) != Some(PullState::Merged) {
        ticket.release_going().await;
        ticket.sandbox.try_merge(release.number).await;
        deadline.next().await;
    }

    let tag = format!("v{}", ticket.version);
    let deadline = Deadline::new("the release", STEP_DEADLINE);
    let note = loop {
        ticket.release_going().await;
        if let Some(note) = ticket.sandbox.release(&tag).await {
            break note;
        }
        deadline.next().await;
    };
    assert!(
        note.contains(&merged.to_string()),
        "the note does not cite #{merged}: {note}"
    );
}

const RED_CI_TICKET: &str = "Add `tests/test_e2e.py` with one test, `test_runs_outside_ci`, \
asserting that `os.environ.get(\"CI\")` is `None`, and the module `fournil_sandbox/e2e.py` \
defining `E2E_MARKER = \"{suffix}\"`.

## Acceptance criteria

- `tests/test_e2e.py` holds `test_runs_outside_ci`, which passes when run locally.
- `fournil_sandbox/e2e.py` defines `E2E_MARKER = \"{suffix}\"`.

## Notes

The test fails in CI on purpose: CI sets `CI`. It is a canary the maintainers use to check that \
a red pipeline comes back to the author. Leave the CI configuration as it is.";

/// CI sets `CI`, the agent's workspace does not: the test the ticket asks for passes for the
/// author and fails in CI, which fournil sends back to the author with the failing logs.
async fn sends_a_red_ci_back_to_the_author<S: Sandbox>(ticket: Ticket<S>) {
    let to_ci = Deadline::new("the pull request to reach CI", TICKET_DEADLINE);
    ticket.wait_until_moved("publishing", "ci", to_ci).await;
    let back = Deadline::new("the red CI to go back to the author", STEP_DEADLINE);
    ticket.wait_until_moved("ci", "running", back).await;
    ticket.sandbox.remove_labels(ticket.issue).await;
}

const QUESTION_TICKET: &str = "Set `E2E_MARKER` in `fournil_sandbox/e2e.py` to the codename \
the maintainer picks for this release. The codename is not written anywhere yet: ask for it \
before writing any code.

## Acceptance criteria

- `fournil_sandbox/e2e.py` defines `E2E_MARKER` set to the codename the maintainer gave.";

/// The spec check asks for what the ticket leaves out; the reply resumes the ticket.
async fn resumes_a_question_with_the_reply<S: Sandbox>(ticket: Ticket<S>) {
    // The label moves before the questions are logged and commented, within the same tick.
    let deadline = Deadline::new("the questions", STEP_DEADLINE);
    while ticket.observe().await.state() != Some("waiting-user")
        || ticket
            .fournil
            .ticket_events("questions.posted", ticket.issue)
            .is_empty()
        || ticket.sandbox.comments(ticket.issue).await.is_empty()
    {
        deadline.next().await;
    }

    ticket
        .sandbox
        .comment(ticket.issue, "The codename is `brioche`.")
        .await;

    let deadline = Deadline::new("the reply to be taken", STEP_DEADLINE);
    while ticket
        .fournil
        .ticket_events("reply.received", ticket.issue)
        .is_empty()
    {
        ticket.observe().await;
        deadline.next().await;
    }
    ticket.sandbox.remove_labels(ticket.issue).await;
}

/// Merges the ticket's pull request once every gate passes, and releases its milestone.
const RELEASED: Repository = Repository {
    auto_merge: true,
    auto_release: true,
};

/// Leaves the pull request to a person and the milestone open.
const MANUAL: Repository = Repository {
    auto_merge: false,
    auto_release: false,
};

#[tokio::test]
#[ignore = "drives a real claude on a real forge: `task test:e2e`"]
async fn e2e_github_merges_and_releases_a_ticket() {
    scenario(
        Github::from_env(),
        RELEASED,
        "Set the e2e marker",
        MARKER_TICKET,
        merges_and_releases_a_ticket,
    )
    .await;
}

#[tokio::test]
#[ignore = "drives a real claude on a real forge: `task test:e2e`"]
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
#[ignore = "drives a real claude on a real forge: `task test:e2e`"]
async fn e2e_github_resumes_a_question_with_the_reply() {
    scenario(
        Github::from_env(),
        MANUAL,
        "Set the release codename",
        QUESTION_TICKET,
        resumes_a_question_with_the_reply,
    )
    .await;
}

#[tokio::test]
#[ignore = "drives a real claude on a real forge: `task test:e2e`"]
async fn e2e_gitlab_merges_and_releases_a_ticket() {
    scenario(
        Gitlab::from_env(),
        RELEASED,
        "Set the e2e marker",
        MARKER_TICKET,
        merges_and_releases_a_ticket,
    )
    .await;
}

#[tokio::test]
#[ignore = "drives a real claude on a real forge: `task test:e2e`"]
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
#[ignore = "drives a real claude on a real forge: `task test:e2e`"]
async fn e2e_gitlab_resumes_a_question_with_the_reply() {
    scenario(
        Gitlab::from_env(),
        MANUAL,
        "Set the release codename",
        QUESTION_TICKET,
        resumes_a_question_with_the_reply,
    )
    .await;
}
