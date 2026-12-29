use domain::budget::{Tokens, Usage};
use domain::command::UnderReview;
use domain::outcome::{AuthorOutcome, Outcome, Role, Verdict};
use domain::ports::gateway::GatewayAccess;
use domain::repo::RepoRef;
use domain::run::{
    Allotment, Charge, CommitId, GitRemote, LeasedModel, Manifest, MirrorSpec, Model, ModelApi,
    RunEnd, RunId, RunInput, SessionId, TargetSpec, Usd,
};
use domain::secret::Secret;
use domain::ticket::{Access, Account, Issue, IssueNumber, TicketId, TicketState};

use crate::{Review, review, spec};

fn issue() -> Issue {
    Issue {
        ticket: TicketId {
            repo: RepoRef::new("github.com", "acme/shop"),
            issue: IssueNumber(42),
        },
        title: "Add a cart".into(),
        body: "Users keep items for later.".into(),
        author: Account {
            login: "alice".into(),
            access: Access::Write,
        },
        state: TicketState::Review,
        ready_by: None,
        ready_at: None,
        state_since: None,
        depends_on: Vec::new(),
        unresolved_depends_on: Vec::new(),
        edited: None,
        profile_labels: vec![],
        labels: vec![],
    }
}

fn under_review() -> UnderReview {
    UnderReview {
        head: CommitId("d".repeat(40)),
        diff: "+cart\n".into(),
    }
}

fn remote() -> GitRemote {
    GitRemote {
        url: "https://github.com/acme/shop.git".into(),
        username: "x-access-token".into(),
        token: Secret::new("unused"),
    }
}

fn target() -> TargetSpec {
    TargetSpec {
        repo: issue().ticket.repo,
        remote: remote(),
        base: CommitId("b".repeat(40)),
        checkout: "b".repeat(40),
    }
}

fn model() -> LeasedModel {
    LeasedModel {
        id: Model("claude-opus-5-5".into()),
        api: ModelApi::Anthropic,
        prices: Some(domain::run::Prices::flat(5.0, 25.0)),
        gateway: GatewayAccess {
            base_url: "http://127.0.0.1:4100/models/anthropic".into(),
            token: Secret::new("fournil-run-token"),
        },
    }
}

fn charge() -> Charge {
    Charge {
        workspace: uuid::Uuid::from_u128(1),
        profile: Some("careful".into()),
        budget: None,
    }
}

fn manifest(end: Option<RunEnd>) -> Manifest {
    Manifest {
        run: RunId("r2".into()),
        ticket: issue().ticket,
        role: Role::Reviewer,
        charge: None,
        model: model().id,
        base: target().base,
        mirrors: Vec::new(),
        session: Some(SessionId("s2".into())),
        usage: Usage {
            tokens: Tokens(20_000),
            cost: Some(Usd(0.4)),
        },
        started_at: "2026-12-13T10:00:00Z".parse().unwrap(),
        ended_at: None,
        end,
        bundle: None,
        reviewed: None,
        broker_projects: Vec::new(),
    }
}

#[test]
fn reviews_in_a_fresh_session_at_the_head_of_the_base_branch() {
    let mirrors = [MirrorSpec {
        repo: RepoRef::new("github.com", "acme/billing"),
        remote: remote(),
        head: CommitId("c".repeat(40)),
        default_branch: "main".into(),
        description: None,
    }];

    let spec = spec(
        RunId("r2".into()),
        &issue(),
        under_review(),
        target(),
        &mirrors,
        Allotment {
            model: model(),
            budget: Some(Usd(3.0)),
        },
        charge(),
    );

    assert_eq!(
        (
            spec.role,
            &spec.model,
            spec.resume,
            spec.budget,
            &spec.charge
        ),
        (Role::Reviewer, &model(), None, Some(Usd(3.0)), &charge())
    );
    assert_eq!(spec.workspace.target.base, target().base);
    assert_eq!(spec.workspace.target.checkout, "b".repeat(40));
    assert_eq!(spec.workspace.mirrors, mirrors);
}

#[test]
fn never_reaches_the_broker() {
    let spec = spec(
        RunId("r2".into()),
        &issue(),
        under_review(),
        target(),
        &[],
        Allotment {
            model: model(),
            budget: Some(Usd(3.0)),
        },
        charge(),
    );

    assert_eq!(spec.broker_projects, [""; 0]);
}

#[test]
fn hands_the_change_over_as_a_diff_beside_the_ticket() {
    let spec = spec(
        RunId("r2".into()),
        &issue(),
        under_review(),
        target(),
        &[],
        Allotment {
            model: model(),
            budget: Some(Usd(3.0)),
        },
        charge(),
    );

    let RunInput::Review { ticket, head, diff } = spec.input else {
        panic!("not a review input: {:?}", spec.input);
    };
    assert_eq!(head, under_review().head);
    assert_eq!(
        (ticket.title.as_str(), ticket.body.as_str(), diff.as_str()),
        ("Add a cart", "Users keep items for later.", "+cart\n")
    );
}

#[test]
fn reads_the_verdict_of_a_finished_review() {
    let manifest = manifest(Some(RunEnd::Finished {
        outcome: Outcome::Reviewer(Verdict::Approve),
    }));

    let review = review(&manifest);

    assert_eq!(review, Review::Verdict(Verdict::Approve));
}

#[test]
fn a_review_with_no_end_is_running() {
    let manifest = manifest(None);

    let review = review(&manifest);

    assert_eq!(review, Review::Running);
}

#[test]
fn a_review_that_ended_without_a_verdict_says_why() {
    let ends = [
        (RunEnd::BudgetSpent, "the budget was spent"),
        (RunEnd::Cancelled, "the run was cancelled"),
        (
            RunEnd::Crashed {
                reason: "exit 1".into(),
            },
            "exit 1",
        ),
        (
            RunEnd::Finished {
                outcome: Outcome::Author(AuthorOutcome::Failed { reason: "x".into() }),
            },
            "the run ended with no reviewer outcome",
        ),
    ];

    for (end, reason) in ends {
        let review = review(&manifest(Some(end.clone())));

        assert_eq!(
            review,
            Review::NoVerdict {
                reason: reason.into()
            },
            "{end:?}"
        );
    }
}
