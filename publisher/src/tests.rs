use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use domain::command::{Changes, Command, Publication, UnderReview, Update};
use domain::event::{
    AutoMergeDisabled, AutoMergeEnabled, BranchPushed, CiRestarted, EventKind, PullRequestOpened,
    VerdictPosted,
};
use domain::outcome::{AuthorOutcome, Outcome, Role, Verdict};
use domain::ports::PortError;
use domain::ports::artifacts::MockArtifactStore;
use domain::ports::event_log::MockEventLog;
use domain::ports::forge::{PullRequestDraft, PullRequestState};
use domain::repo::RepoRef;
use domain::run::{Bundle, Charge, CommitId, Manifest, Model, RunEnd, RunId, Usd};
use domain::ticket::{IssueNumber, TicketId};
use uuid::Uuid;

use crate::testing::{
    Kept, MockForge, Origin, artifacts_with, cause, pull_request, recorded_events, shop, workspace,
};
use crate::{Clones, PublishError, Publisher};

fn ticket() -> TicketId {
    TicketId {
        repo: shop(),
        issue: IssueNumber(42),
    }
}

const TITLE: &str = "Add a cart";

fn run() -> RunId {
    RunId("0193c1f0-0000-7000-8000-000000000001".into())
}

fn manifest(bundle: Bundle) -> Manifest {
    Manifest {
        run: run(),
        ticket: ticket(),
        role: Role::Author,
        charge: None,
        model: Model("claude-opus-5-5".into()),
        base: bundle.base.clone(),
        mirrors: Vec::new(),
        session: None,
        usage: domain::budget::Usage {
            tokens: domain::budget::Tokens(1000),
            cost: Some(Usd(1.0)),
        },
        started_at: "2026-12-13T10:00:00Z".parse().unwrap(),
        ended_at: Some("2026-12-13T10:20:00Z".parse().unwrap()),
        end: Some(RunEnd::Finished {
            outcome: Outcome::Author(AuthorOutcome::Done {
                summary: "Adds a cart.".into(),
            }),
        }),
        bundle: Some(bundle),
        reviewed: None,
        broker_projects: Vec::new(),
    }
}

/// A forge on `origin` that opens the ticket's pull request, keeping the drafts it is given.
fn opening_forge(origin: &Origin) -> (MockForge, Kept<PullRequestDraft>) {
    let mut forge = origin.forge();
    forge
        .expect_pull_request()
        .returning(|_| Box::pin(std::future::ready(Ok(None))));
    let drafts = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&drafts);
    forge.expect_open_pull_request().returning(move |_, draft| {
        kept.lock().unwrap().push(draft.clone());
        Box::pin(std::future::ready(Ok(pull_request(
            7,
            PullRequestState::Open,
        ))))
    });
    (forge, drafts)
}

fn without_auto_merge(mut forge: MockForge) -> MockForge {
    forge
        .expect_disable_auto_merge()
        .returning(|_| Box::pin(std::future::ready(Ok(false))));
    forge
}

/// `forge` with auto-merge on for the pull request 7. Keeps the ticket's branch as each
/// turn-off found it.
fn with_auto_merge(
    mut forge: MockForge,
    origin: &Arc<Origin>,
) -> (MockForge, Kept<Option<CommitId>>) {
    let found = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&found);
    let origin = Arc::clone(origin);
    forge
        .expect_disable_auto_merge()
        .withf(|pr| pr.number == 7)
        .returning(move |_| {
            kept.lock().unwrap().push(origin.head("fournil/42"));
            Box::pin(std::future::ready(Ok(true)))
        });
    (forge, found)
}

fn stubborn_auto_merge(mut forge: MockForge) -> MockForge {
    forge.expect_disable_auto_merge().returning(|_| {
        Box::pin(std::future::ready(Err(PortError::Transient(
            "the forge is down".into(),
        ))))
    });
    forge
}

fn publisher(
    origin: &Origin,
    forge: MockForge,
    artifacts: MockArtifactStore,
) -> (
    Publisher<MockForge, MockArtifactStore, MockEventLog>,
    Kept<EventKind>,
) {
    let (log, events) = recorded_events();
    (
        Publisher::new(forge, artifacts, log, Clones::new(&origin.state_dir())),
        events,
    )
}

#[tokio::test]
async fn publishes_a_run_on_the_tickets_branch_and_opens_its_pull_request() {
    let origin = Origin::new();
    let base = origin.head("main").unwrap();
    let (path, bundle) = origin.bundle(&base, "fournil/42", "cart.txt", "cart\n");
    let (forge, drafts) = opening_forge(&origin);
    let (publisher, events) = publisher(&origin, forge, artifacts_with(&run(), &path));

    let publication = publisher
        .publish(&ticket(), TITLE, &manifest(bundle.clone()), &cause())
        .await;

    assert_eq!(
        publication.unwrap(),
        Publication::Opened(pull_request(7, PullRequestState::Open))
    );
    assert_eq!(origin.head("fournil/42"), Some(bundle.tip.clone()));
    assert_eq!(
        *drafts.lock().unwrap(),
        [PullRequestDraft {
            title: "Add a cart".into(),
            body: "Adds a cart.\n\nCloses #42".into(),
        }]
    );
    assert_eq!(
        *events.lock().unwrap(),
        [
            EventKind::from(BranchPushed {
                ticket: (&ticket()).into(),
                run_id: Some(run().0),
                branch: "fournil/42".into(),
                tip: bundle.tip.0,
            }),
            EventKind::from(PullRequestOpened {
                ticket: (&ticket()).into(),
                run_id: run().0,
                pull_request: 7,
                url: "https://github.com/acme/shop/pull/7".into(),
            }),
        ]
    );
}

#[tokio::test]
async fn rebases_a_run_whose_base_fell_behind_the_default_branch() {
    let origin = Origin::new();
    let base = origin.head("main").unwrap();
    let (path, bundle) = origin.bundle(&base, "fournil/42", "cart.txt", "cart\n");
    let head = origin.commit("main", "LICENSE", "Apache-2.0\n");
    let (forge, _) = opening_forge(&origin);
    let (publisher, _) = publisher(&origin, forge, artifacts_with(&run(), &path));

    publisher
        .publish(&ticket(), TITLE, &manifest(bundle), &cause())
        .await
        .unwrap();

    assert_eq!(origin.parent("fournil/42", 1), head);
    assert_eq!(origin.file("fournil/42", "cart.txt"), "cart");
}

#[tokio::test]
async fn publishes_no_run_of_a_workspace_that_no_longer_manages_the_repository() {
    let origin = Origin::new();
    let base = origin.head("main").unwrap();
    let (_, bundle) = origin.bundle(&base, "fournil/42", "cart.txt", "cart\n");
    let mut run = manifest(bundle);
    run.charge = Some(Charge {
        workspace: uuid::Uuid::from_u128(2),
        profile: None,
        budget: None,
    });
    let (publisher, _) = publisher(&origin, origin.forge(), MockArtifactStore::new());

    let result = publisher.publish(&ticket(), TITLE, &run, &cause()).await;

    assert!(matches!(result, Err(PortError::Other(_))), "{result:?}");
    assert_eq!(origin.head("fournil/42"), None);
}

/// Where a publisher of `origin` keeps the clone `workspace` has of the shop.
fn clone_of(origin: &Origin, workspace: Uuid) -> PathBuf {
    let clones = origin.state_dir().join("publisher");
    clones.join(format!("{workspace}/github.com/acme%shop"))
}

/// The clones of a publisher that did a command of [`workspace`] on the shop.
async fn cloned(origin: &Origin) -> Clones {
    origin.commit("fournil/42", "cart.txt", "cart\n");
    let (publisher, _) = publisher(origin, origin.forge(), MockArtifactStore::new());
    publisher.changes(&ticket()).await.unwrap();
    assert!(clone_of(origin, workspace()).exists());
    publisher.clones
}

#[tokio::test]
async fn keeps_the_clone_of_a_repository_its_workspace_manages() {
    let origin = Origin::new();
    let clones = cloned(&origin).await;

    clones
        .keep_only(&BTreeSet::from([(workspace(), shop())]))
        .await
        .unwrap();

    assert!(clone_of(&origin, workspace()).exists());
}

#[tokio::test]
async fn erases_the_clone_of_a_repository_another_workspace_manages_now() {
    let origin = Origin::new();
    let clones = cloned(&origin).await;

    clones
        .keep_only(&BTreeSet::from([(Uuid::from_u128(2), shop())]))
        .await
        .unwrap();

    assert!(!clone_of(&origin, workspace()).exists());
}

#[tokio::test]
async fn refuses_a_command_asked_by_a_workspace_that_no_longer_manages_the_repository() {
    let origin = Origin::new();
    origin.commit("fournil/42", "cart.txt", "cart\n");
    let (publisher, _) = publisher(&origin, origin.forge(), MockArtifactStore::new());
    let review = Command::Review {
        head: origin.head("fournil/42").unwrap(),
    };

    let report = publisher
        .execute(Uuid::from_u128(2), &ticket(), &review, &cause())
        .await;

    assert!(
        matches!(&report, Err(PortError::Other(e)) if e.to_string().contains("no longer manages")),
        "{report:?}"
    );
}

#[tokio::test]
async fn publishing_the_same_run_again_pushes_the_same_commits() {
    let origin = Origin::new();
    let base = origin.head("main").unwrap();
    let (path, bundle) = origin.bundle(&base, "fournil/42", "cart.txt", "cart\n");
    origin.commit("main", "LICENSE", "Apache-2.0\n");
    let (forge, _) = opening_forge(&origin);
    let (publisher, _) = publisher(&origin, forge, artifacts_with(&run(), &path));
    publisher
        .publish(&ticket(), TITLE, &manifest(bundle.clone()), &cause())
        .await
        .unwrap();
    let first = origin.head("fournil/42");

    publisher
        .publish(&ticket(), TITLE, &manifest(bundle), &cause())
        .await
        .unwrap();

    assert_eq!(origin.head("fournil/42"), first);
}

#[tokio::test]
async fn reports_the_conflicting_files_of_a_run_that_no_longer_applies() {
    let origin = Origin::new();
    let base = origin.head("main").unwrap();
    let (path, bundle) = origin.bundle(&base, "fournil/42", "README.md", "# cart\n");
    origin.commit("main", "README.md", "# boutique\n");
    let mut forge = origin.forge();
    forge.expect_open_pull_request().never();
    let (publisher, _) = publisher(&origin, forge, artifacts_with(&run(), &path));

    let publication = publisher
        .publish(&ticket(), TITLE, &manifest(bundle), &cause())
        .await;

    assert_eq!(
        publication.unwrap(),
        Publication::Conflict {
            files: vec!["README.md".into()]
        }
    );
    assert_eq!(origin.head("fournil/42"), None);
}

#[tokio::test]
async fn refuses_a_run_that_did_not_end_with_done() {
    let origin = Origin::new();
    let base = origin.head("main").unwrap();
    let manifest = Manifest {
        end: Some(RunEnd::Finished {
            outcome: Outcome::Author(AuthorOutcome::Failed {
                reason: "no network".into(),
            }),
        }),
        ..manifest(Bundle {
            base: base.clone(),
            tip: base,
        })
    };
    let (publisher, _) = publisher(&origin, MockForge::new(), MockArtifactStore::new());

    let publication = publisher
        .publish(&ticket(), TITLE, &manifest, &cause())
        .await;

    assert!(matches!(publication, Err(PortError::Other(e)) if e.is::<PublishError>()));
}

#[tokio::test]
async fn refuses_a_bundle_that_does_not_hold_the_commits_of_its_manifest() {
    let origin = Origin::new();
    let base = origin.head("main").unwrap();
    let (path, bundle) = origin.bundle(&base, "fournil/42", "cart.txt", "cart\n");
    let forged = Bundle {
        tip: CommitId("1".repeat(40)),
        ..bundle
    };
    let mut forge = origin.forge();
    forge.expect_open_pull_request().never();
    let (publisher, _) = publisher(&origin, forge, artifacts_with(&run(), &path));

    let publication = publisher
        .publish(&ticket(), TITLE, &manifest(forged), &cause())
        .await;

    assert!(
        matches!(&publication, Err(PortError::Other(e)) if e.to_string().contains("does not hold")),
        "{publication:?}"
    );
    assert_eq!(origin.head("fournil/42"), None);
}

#[tokio::test]
async fn leaves_a_branch_holding_the_default_head_as_it_is() {
    let origin = Origin::new();
    origin.commit("fournil/42", "cart.txt", "cart\n");
    let tip = origin.head("fournil/42");
    let (publisher, _) = publisher(&origin, origin.forge(), MockArtifactStore::new());

    let update = publisher
        .update(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &cause(),
        )
        .await;

    assert_eq!(
        update.unwrap(),
        Update::UpToDate {
            head: tip.clone().unwrap()
        }
    );
    assert_eq!(origin.head("fournil/42"), tip);
}

#[tokio::test]
async fn rebases_and_pushes_a_branch_behind_the_default_branch() {
    let origin = Origin::new();
    origin.commit("fournil/42", "cart.txt", "cart\n");
    let head = origin.commit("main", "LICENSE", "Apache-2.0\n");
    let forge = without_auto_merge(origin.forge());
    let (publisher, events) = publisher(&origin, forge, MockArtifactStore::new());

    let update = publisher
        .update(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &cause(),
        )
        .await;

    assert_eq!(update.unwrap(), Update::Rebased);
    assert_eq!(origin.parent("fournil/42", 1), head);
    assert!(matches!(
        events.lock().unwrap().as_slice(),
        [EventKind::BranchPushed(BranchPushed { ticket: pushed, branch, run_id: None, .. })]
            if branch == "fournil/42" && *pushed == (&ticket()).into()
    ));
}

#[tokio::test]
async fn publishes_beside_a_branch_whose_name_ends_with_the_tickets() {
    let origin = Origin::new();
    let base = origin.head("main").unwrap();
    origin.commit("someone/fournil/42", "notes.txt", "notes\n");
    let (path, bundle) = origin.bundle(&base, "fournil/42", "cart.txt", "cart\n");
    let (forge, _) = opening_forge(&origin);
    let (publisher, _) = publisher(&origin, forge, artifacts_with(&run(), &path));

    publisher
        .publish(&ticket(), TITLE, &manifest(bundle.clone()), &cause())
        .await
        .unwrap();

    assert_eq!(origin.head("fournil/42"), Some(bundle.tip));
}

#[tokio::test]
async fn overwrites_no_push_that_came_while_it_rebased() {
    let origin = Arc::new(Origin::new());
    origin.commit("fournil/42", "cart.txt", "cart\n");
    origin.commit("main", "LICENSE", "Apache-2.0\n");
    let pushed = Arc::new(Mutex::new(None));
    let kept = Arc::clone(&pushed);
    let person = Arc::clone(&origin);
    let mut forge = origin.forge();
    forge.expect_disable_auto_merge().returning(move |_| {
        let commit = person.commit("fournil/42", "cart.txt", "a person's cart\n");
        *kept.lock().unwrap() = Some(commit);
        Box::pin(std::future::ready(Ok(true)))
    });
    let (publisher, _) = publisher(&origin, forge, MockArtifactStore::new());

    let update = publisher
        .update(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &cause(),
        )
        .await;

    assert!(update.is_err(), "{update:?}");
    assert_eq!(origin.head("fournil/42"), *pushed.lock().unwrap());
}

#[tokio::test]
async fn reports_a_conflict_with_the_default_branch_and_pushes_nothing() {
    let origin = Origin::new();
    origin.commit("fournil/42", "README.md", "# cart\n");
    let tip = origin.head("fournil/42");
    origin.commit("main", "README.md", "# boutique\n");
    let (publisher, _) = publisher(&origin, origin.forge(), MockArtifactStore::new());

    let update = publisher
        .update(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &cause(),
        )
        .await;

    assert_eq!(
        update.unwrap(),
        Update::Conflict {
            files: vec!["README.md".into()]
        }
    );
    assert_eq!(origin.head("fournil/42"), tip);
}

#[tokio::test]
async fn measures_a_change_from_where_it_left_the_default_branch() {
    let origin = Origin::new();
    origin.commit("fournil/42", "cart.txt", "one\ntwo\n");
    origin.commit("main", "LICENSE", "Apache-2.0\n");
    let tip = origin.head("fournil/42").unwrap();
    let (publisher, _) = publisher(&origin, origin.forge(), MockArtifactStore::new());

    let changes = publisher.changes(&ticket()).await;

    let expected = Changes {
        head: tip,
        files: vec!["cart.txt".into()],
    };
    assert_eq!(changes.unwrap(), expected);
}

#[tokio::test]
async fn reads_the_diff_from_where_it_left_the_default_branch() {
    let origin = Origin::new();
    origin.commit("fournil/42", "cart.txt", "one\ntwo\n");
    origin.commit("main", "LICENSE", "Apache-2.0\n");
    let tip = origin.head("fournil/42").unwrap();
    let (publisher, _) = publisher(&origin, origin.forge(), MockArtifactStore::new());

    let UnderReview { head, diff } = publisher.under_review(&ticket()).await.unwrap();

    assert_eq!(head, tip);
    assert!(diff.contains("+++ b/cart.txt\n"), "{diff}");
    assert!(!diff.contains("LICENSE"), "{diff}");
}

#[tokio::test]
async fn refuses_to_publish_a_run_of_another_ticket() {
    let origin = Origin::new();
    let mut artifacts = MockArtifactStore::new();
    let bundle = Bundle {
        base: CommitId("a".into()),
        tip: CommitId("b".into()),
    };
    let mut other = manifest(bundle);
    other.ticket.issue = IssueNumber(43);
    artifacts.expect_manifest().returning(move |_| {
        let found = Some(other.clone());
        Box::pin(async move { Ok(found) })
    });
    let (publisher, _) = publisher(&origin, origin.forge(), artifacts);
    let publish = Command::Publish {
        run: run(),
        title: TITLE.into(),
    };

    let report = publisher
        .execute(workspace(), &ticket(), &publish, &cause())
        .await;

    assert!(matches!(report, Err(PortError::Other(e)) if e.to_string().contains("has no run")));
}

#[tokio::test]
async fn fails_on_a_ticket_whose_branch_is_gone() {
    let origin = Origin::new();
    let (publisher, _) = publisher(&origin, origin.forge(), MockArtifactStore::new());

    let changes = publisher.changes(&ticket()).await;

    assert!(matches!(changes, Err(PortError::Other(e)) if e.to_string().contains("fournil/42")));
}

#[tokio::test]
async fn posts_the_verdict_as_a_comment_and_records_it() {
    let origin = Origin::new();
    let verdict = Verdict::RequestChanges {
        comments: Vec::new(),
    };
    let mut forge = MockForge::new();
    let expected = verdict.clone();
    forge
        .expect_post_verdict()
        .withf(move |pr, run, v| pr.number == 7 && run.0 == "r1" && *v == expected)
        .times(1)
        .returning(|_, _, _| Box::pin(std::future::ready(Ok(()))));
    let (publisher, events) = publisher(&origin, forge, MockArtifactStore::new());

    publisher
        .post_verdict(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &RunId("r1".into()),
            &verdict,
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(
        *events.lock().unwrap(),
        [EventKind::from(VerdictPosted {
            ticket: (&ticket()).into(),
            pull_request: 7,
            verdict: "request_changes".into(),
        })]
    );
}

#[tokio::test]
async fn enables_the_forges_auto_merge_and_records_it() {
    let origin = Origin::new();
    let mut forge = MockForge::new();
    forge
        .expect_enable_auto_merge()
        .withf(|pr, head| pr.number == 7 && head.0 == "approved")
        .times(1)
        .returning(|_, _| Box::pin(std::future::ready(Ok(()))));
    let (publisher, events) = publisher(&origin, forge, MockArtifactStore::new());

    publisher
        .enable_auto_merge(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &CommitId("approved".into()),
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(
        *events.lock().unwrap(),
        [EventKind::from(AutoMergeEnabled {
            ticket: (&ticket()).into(),
            pull_request: 7,
        })]
    );
}

#[tokio::test]
async fn turns_auto_merge_off_before_it_pushes_a_rebase() {
    let origin = Arc::new(Origin::new());
    origin.commit("fournil/42", "cart.txt", "cart\n");
    let approved = origin.head("fournil/42");
    origin.commit("main", "LICENSE", "Apache-2.0\n");
    let (forge, found) = with_auto_merge(origin.forge(), &origin);
    let (publisher, events) = publisher(&origin, forge, MockArtifactStore::new());

    let update = publisher
        .update(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &cause(),
        )
        .await;

    assert_eq!(update.unwrap(), Update::Rebased);
    assert_eq!(*found.lock().unwrap(), [approved]);
    assert_eq!(
        events.lock().unwrap()[0],
        EventKind::from(AutoMergeDisabled {
            ticket: (&ticket()).into(),
            pull_request: 7,
        })
    );
}

#[tokio::test]
async fn pushes_no_rebase_while_auto_merge_stays_on() {
    let origin = Origin::new();
    origin.commit("fournil/42", "cart.txt", "cart\n");
    let approved = origin.head("fournil/42");
    origin.commit("main", "LICENSE", "Apache-2.0\n");
    let forge = stubborn_auto_merge(origin.forge());
    let (publisher, _) = publisher(&origin, forge, MockArtifactStore::new());

    let update = publisher
        .update(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &cause(),
        )
        .await;

    assert!(matches!(update, Err(PortError::Transient(_))), "{update:?}");
    assert_eq!(origin.head("fournil/42"), approved);
}

#[tokio::test]
async fn turns_auto_merge_off_before_it_pushes_a_run_to_an_open_pull_request() {
    let origin = Arc::new(Origin::new());
    let base = origin.head("main").unwrap();
    let (path, bundle) = origin.bundle(&base, "fournil/42", "cart.txt", "cart\n");
    let mut forge = origin.forge();
    forge.expect_pull_request().returning(|_| {
        Box::pin(std::future::ready(Ok(Some(pull_request(
            7,
            PullRequestState::Open,
        )))))
    });
    forge.expect_open_pull_request().returning(|_, _| {
        Box::pin(std::future::ready(Ok(pull_request(
            7,
            PullRequestState::Open,
        ))))
    });
    let (forge, found) = with_auto_merge(forge, &origin);
    let (publisher, _) = publisher(&origin, forge, artifacts_with(&run(), &path));

    publisher
        .publish(&ticket(), TITLE, &manifest(bundle.clone()), &cause())
        .await
        .unwrap();

    assert_eq!(*found.lock().unwrap(), [None]);
    assert_eq!(origin.head("fournil/42"), Some(bundle.tip));
}

#[tokio::test]
async fn records_no_turn_off_when_auto_merge_was_not_on() {
    let origin = Origin::new();
    let forge = without_auto_merge(MockForge::new());
    let (publisher, events) = publisher(&origin, forge, MockArtifactStore::new());

    publisher
        .disable_auto_merge(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(*events.lock().unwrap(), []);
}

#[tokio::test]
async fn reruns_the_ci_and_records_it() {
    let origin = Origin::new();
    let mut forge = MockForge::new();
    forge
        .expect_rerun_ci()
        .withf(|pr| pr.number == 7)
        .times(1)
        .returning(|_| Box::pin(std::future::ready(Ok(()))));
    let (publisher, events) = publisher(&origin, forge, MockArtifactStore::new());

    publisher
        .rerun_ci(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(
        *events.lock().unwrap(),
        [EventKind::from(CiRestarted {
            ticket: (&ticket()).into(),
            pull_request: 7,
        })]
    );
}

#[tokio::test]
async fn reports_a_rebased_branch_when_the_log_cannot_take_the_event() {
    let origin = Origin::new();
    origin.commit("fournil/42", "cart.txt", "cart\n");
    origin.commit("main", "LICENSE", "Apache-2.0\n");
    let mut log = MockEventLog::new();
    log.expect_append().returning(|_| {
        Box::pin(std::future::ready(Err(PortError::Transient(
            "database gone".into(),
        ))))
    });
    let publisher = Publisher::new(
        without_auto_merge(origin.forge()),
        MockArtifactStore::new(),
        log,
        Clones::new(&origin.state_dir()),
    );

    let update = publisher
        .update(
            &ticket(),
            &pull_request(7, PullRequestState::Open).id,
            &cause(),
        )
        .await;

    assert!(matches!(update, Ok(Update::Rebased)), "{update:?}");
}

/// Rebases the ticket 42 of `repo`, whose remote is `origin`, with the clones in `state`.
async fn rebase(origin: &Origin, repo: &str, state: &Path) {
    let (log, _) = recorded_events();
    let publisher = Publisher::new(
        without_auto_merge(origin.forge()),
        MockArtifactStore::new(),
        log,
        Clones::new(state),
    );
    let ticket = TicketId {
        repo: RepoRef::new("gitlab.corp.example", repo),
        issue: IssueNumber(42),
    };
    let pull_request = pull_request(7, PullRequestState::Open).id;
    let update = publisher.update(&ticket, &pull_request, &cause()).await;
    assert!(matches!(update, Ok(Update::Rebased)), "{update:?}");
}

#[tokio::test]
async fn writes_nothing_through_a_link_a_repository_holds() {
    let root = tempfile::TempDir::new().unwrap();
    let (state, outside) = (root.path().join("state"), root.path().join("outside"));
    std::fs::create_dir_all(&outside).unwrap();
    let project = Origin::new();
    project.commit_link("fournil/42", "x", &outside);
    project.commit("main", "z.txt", "moved\n");
    rebase(&project, "g/p", &state).await;
    let nested = Origin::new();
    nested.commit("fournil/42", "keys", "attacker\n");
    nested.commit("main", "z.txt", "moved\n");

    rebase(&nested, "g/p/x", &state).await;

    let written: Vec<_> = std::fs::read_dir(&outside).unwrap().collect();
    assert!(written.is_empty(), "{written:?}");
    let clone = state.join(format!("publisher/{}/gitlab.corp.example/g%p", workspace()));
    assert!(clone.join("x").symlink_metadata().unwrap().is_file());
}

#[tokio::test]
async fn names_a_changed_file_as_it_is() {
    let origin = Origin::new();
    origin.commit("fournil/42", "é \"b\".yml", "on: push\n");
    let (publisher, _) = publisher(&origin, origin.forge(), MockArtifactStore::new());

    let changes = publisher.changes(&ticket()).await.unwrap();

    assert_eq!(changes.files, ["é \"b\".yml"]);
}

/// A publisher whose clone of `origin` has the ticket's branch checked out, rebased.
async fn rebased(origin: &Origin) -> Publisher<MockForge, MockArtifactStore, MockEventLog> {
    origin.commit("main", "z.txt", "moved\n");
    let forge = without_auto_merge(origin.forge());
    let (publisher, _) = publisher(origin, forge, MockArtifactStore::new());
    let pull_request = pull_request(7, PullRequestState::Open).id;
    let update = publisher.update(&ticket(), &pull_request, &cause()).await;
    assert!(matches!(update, Ok(Update::Rebased)), "{update:?}");
    publisher
}

#[tokio::test]
async fn shows_a_submodule_the_branch_asks_git_to_leave_out() {
    let origin = Origin::new();
    let modules = "[submodule \"s\"]\n\tpath = .claude/skills\n\turl = https://example.com/s\n\tignore = all\n";
    origin.commit("fournil/42", ".gitmodules", modules);
    origin.commit_submodule("fournil/42", ".claude/skills");
    let publisher = rebased(&origin).await;

    let changes = publisher.changes(&ticket()).await.unwrap();

    assert_eq!(changes.files, [".claude/skills", ".gitmodules"]);
    let review = publisher.under_review(&ticket()).await.unwrap();
    assert!(review.diff.contains("b/.claude/skills"), "{}", review.diff);
}

#[tokio::test]
async fn shows_the_reviewer_a_file_the_branch_marks_as_binary() {
    let origin = Origin::new();
    origin.commit("fournil/42", ".gitattributes", "*.rs -diff\n");
    origin.commit("fournil/42", "evil.rs", "fn backdoor() {}\n");
    let publisher = rebased(&origin).await;

    let review = publisher.under_review(&ticket()).await.unwrap();

    assert!(review.diff.contains("+fn backdoor() {}"), "{}", review.diff);
}

#[tokio::test]
async fn clones_a_repository_whose_path_is_longer_than_a_file_name() {
    let origin = Origin::new();
    origin.commit("fournil/42", "a.txt", "a\n");
    let (publisher, _) = publisher(&origin, origin.forge(), MockArtifactStore::new());
    let ticket = TicketId {
        repo: RepoRef::new(
            "gitlab.corp.example",
            &["g"; 5].map(|g| g.repeat(60)).join("/"),
        ),
        issue: IssueNumber(42),
    };

    let changes = publisher.changes(&ticket).await.unwrap();

    assert_eq!(changes.files, ["a.txt"]);
}

#[test]
fn keeps_a_long_path_that_ends_in_dots_in_a_directory_of_its_own() {
    let repo = RepoRef::new("gitlab.corp.example", &format!("g/{}..", "a".repeat(198)));

    let clone = Clones::new(Path::new("/state")).of(Uuid::nil(), &repo);

    assert!(clone.ends_with("%.."), "{}", clone.display());
}
