use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::budget::{Amount, Tokens, Usage};
use domain::config::{AutoRelease, RepositoryConfig};
use domain::event::{
    EventKind, MilestoneClosed, MilestoneStuck, ReleaseNoteSource, ReleasePublished,
    ReleasePullRequestOpened, RunEnded,
};
use domain::outcome::{Outcome, ReleaserOutcome};
use domain::ports::PortError;
use domain::ports::artifacts::MockArtifactStore;
use domain::ports::event_log::MockEventLog;
use domain::ports::forge::{
    CiStatus, MergedPullRequest, PullRequestDraft, PullRequestState, ReleaseDraft,
};
use domain::ports::runner::MockRunner;
use domain::release::{NoteLine, NoteSection, ReleaseNote, SectionKind};
use domain::run::{
    Allotment, Bundle, CommitId, Model, ModelAccess, ReleaseRun, Releaser, RunEnd, RunModel, Usd,
};
use domain::secret::Secret;
use domain::ticket::Milestone;

use super::ReleaseCircuit;
use crate::Publisher;
use crate::testing::{Kept, MockForge, Origin, cause, pull_request, recorded_events, shop};
use domain::release::{NOTE_END as END, NOTE_START as START};

type Circuit = ReleaseCircuit<MockForge, MockArtifactStore, MockEventLog, MockRunner>;

fn milestone(id: u64, title: &str, open: bool) -> Milestone {
    Milestone {
        id,
        title: title.into(),
        open,
        open_issues: 0,
        closed_issues: 4,
    }
}

fn config(auto_release: bool) -> RepositoryConfig {
    RepositoryConfig {
        forge: shop().forge,
        path: shop().path,
        concurrency: NonZeroU32::MIN,
        auto_merge: true,
        auto_release: AutoRelease {
            enabled: auto_release,
            grace: Duration::from_hours(1),
        },
        allowed_authors: None,
        sensitive_paths: Vec::new(),
        max_diff_lines: 1000,
    }
}

fn at(s: &str) -> jiff::Timestamp {
    s.parse().unwrap()
}

/// The milestones of a repository that released 1.1.0 and closed 1.2.0.
fn closed_after_a_release() -> Vec<Milestone> {
    vec![
        milestone(1, "1.1.0", false),
        milestone(2, "1.2.0", false),
        milestone(3, "1.3.0", true),
    ]
}

/// The forge of `origin`, where only the tags in `tags` exist.
fn forge_with_tags(origin: &Origin, tags: &'static [&'static str]) -> MockForge {
    let mut forge = origin.forge();
    forge.expect_tag().returning(move |_, name| {
        let commit = tags.contains(&name).then(|| CommitId("a".repeat(40)));
        Box::pin(std::future::ready(Ok(commit)))
    });
    forge
}

fn with_release_pull_request(forge: &mut MockForge, state: Option<PullRequestState>) {
    forge
        .expect_release_pull_request()
        .returning(move |_| Box::pin(std::future::ready(Ok(state.map(|s| pull_request(9, s))))));
}

fn merged(number: u64, title: &str) -> MergedPullRequest {
    MergedPullRequest {
        number,
        title: title.into(),
        labels: vec!["enhancement".into()],
        url: format!("https://github.com/acme/shop/pull/{number}"),
    }
}

/// A forge listing #8 and #9 as merged since v1.1.0, the only tag.
fn with_merged_since_the_previous_release(forge: &mut MockForge) {
    forge
        .expect_merged_pull_requests()
        .withf(|_, since| since.as_deref() == Some("v1.1.0"))
        .returning(|_, _| {
            let merged = vec![merged(8, "add a cart"), merged(9, "cart totals")];
            Box::pin(std::future::ready(Ok(merged)))
        });
}

/// An artifact store holding the bundle at `path` for any run.
fn artifacts_holding(path: &Path) -> MockArtifactStore {
    let mut artifacts = MockArtifactStore::new();
    let path = path.to_owned();
    artifacts.expect_fetch_bundle().returning(move |_, into| {
        std::fs::copy(&path, into).unwrap();
        Box::pin(std::future::ready(Ok(())))
    });
    artifacts
}

fn runner_never() -> MockRunner {
    let mut runner = MockRunner::new();
    runner.expect_release().never();
    runner
}

fn circuit(
    origin: &Origin,
    forge: MockForge,
    artifacts: MockArtifactStore,
    runner: MockRunner,
) -> (Circuit, Kept<EventKind>) {
    let (log, events) = recorded_events();
    let publisher = Arc::new(Publisher::new(forge, artifacts, log, &origin.state_dir()));
    (ReleaseCircuit::new(publisher, runner), events)
}

/// The releaser of the workspace's defaults.
fn releaser() -> Releaser {
    Releaser {
        allotment: Allotment {
            model: RunModel {
                id: Model("claude-sonnet-5-5".into()),
                access: ModelAccess::AnthropicApiKey(Secret::new("sk-ant-test")),
                prices: Some(domain::run::Prices::flat(3.0, 15.0)),
            },
            budget: budget(),
        },
        workspace: uuid::Uuid::nil(),
    }
}

/// What each release run may spend.
fn budget() -> Amount {
    Amount::Usd(Usd(2.0))
}

fn line(text: &str, pull_requests: &[u64]) -> NoteLine {
    NoteLine {
        text: text.into(),
        pull_requests: pull_requests.to_vec(),
    }
}

/// A note covering #8 and #9.
fn good_note() -> ReleaseNote {
    ReleaseNote {
        sections: vec![NoteSection {
            section: SectionKind::Features,
            lines: vec![line("Shoppers can fill a cart.", &[8, 9])],
        }],
    }
}

/// A release run that ended as `end`, with no commit, having spent $0.50.
fn ended(end: RunEnd) -> ReleaseRun {
    ReleaseRun {
        end,
        bundle: None,
        usage: Usage {
            tokens: Tokens(20_000),
            cost: Some(Usd(0.5)),
        },
        started_at: at("2026-12-13T10:00:00Z"),
        ended_at: at("2026-12-13T10:00:40Z"),
    }
}

/// A runner whose one release run ends as `end`, with no commit.
fn runner_ending(end: RunEnd) -> MockRunner {
    let mut runner = MockRunner::new();
    runner
        .expect_release()
        .times(1)
        .returning(move |_| Box::pin(std::future::ready(Ok(ended(end.clone())))));
    runner
}

/// A release run of 1.2.0 that ends with the bundle of one commit on the release branch and
/// `note`.
fn releasing(origin: &Origin, note: ReleaseNote) -> (MockRunner, Bundle, PathBuf) {
    let head = origin.head("main").unwrap();
    let (path, bundle) = origin.bundle(&head, "fournil/release-1.2.0", "VERSION", "1.2.0\n");
    let mut runner = MockRunner::new();
    let returned = ReleaseRun {
        bundle: Some(bundle.clone()),
        ..ended(RunEnd::Finished {
            outcome: Outcome::Releaser(ReleaserOutcome::Done { note }),
        })
    };
    runner
        .expect_release()
        .withf(move |spec| {
            let numbers: Vec<_> = spec.pull_requests.iter().map(|pr| pr.number).collect();
            spec.version.to_string() == "1.2.0"
                && spec.target.checkout == "main"
                && spec.target.base == head
                && spec.target.repo == shop()
                && spec.model.id == Model("claude-sonnet-5-5".into())
                && spec.budget == budget()
                && numbers == [8, 9]
        })
        .times(1)
        .returning(move |_| Box::pin(std::future::ready(Ok(returned.clone()))));
    (runner, bundle, path)
}

/// A forge where the release pull request is missing, and which keeps the draft it opens.
fn opening_release_pull_request(origin: &Origin) -> (MockForge, Kept<PullRequestDraft>) {
    let mut forge = forge_with_tags(origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    with_merged_since_the_previous_release(&mut forge);
    let drafts = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&drafts);
    forge
        .expect_open_release_pull_request()
        .withf(|release, _| release.branch() == "fournil/release-1.2.0")
        .times(1)
        .returning(move |_, draft| {
            kept.lock().unwrap().push(draft.clone());
            Box::pin(std::future::ready(Ok(pull_request(
                9,
                PullRequestState::Open,
            ))))
        });
    (forge, drafts)
}

async fn advance(circuit: &Circuit, milestones: &[Milestone], now: &str) {
    circuit
        .advance(
            &config(false),
            milestones,
            Some(releaser()),
            at(now),
            &cause(),
        )
        .await
        .unwrap();
}

/// Starts the release run, lets it end, and takes the next tick.
async fn release_run_then_tick(circuit: &Circuit) {
    advance(circuit, &closed_after_a_release(), "2026-12-13T10:00:00Z").await;
    circuit.wait_runs().await;
    advance(circuit, &closed_after_a_release(), "2026-12-13T10:01:00Z").await;
}

#[tokio::test]
async fn opens_the_release_pull_request_with_the_releasers_note() {
    let origin = Origin::new();
    let (runner, bundle, path) = releasing(&origin, good_note());
    let (forge, drafts) = opening_release_pull_request(&origin);
    let (circuit, events) = circuit(&origin, forge, artifacts_holding(&path), runner);

    release_run_then_tick(&circuit).await;

    assert_eq!(origin.head("fournil/release-1.2.0"), Some(bundle.tip));
    let drafts = drafts.lock().unwrap();
    assert_eq!(drafts[0].title, "release 1.2.0");
    assert!(
        drafts[0].body.contains(&format!(
            "{START}\n## Features\n\n- Shoppers can fill a cart. \
             (https://github.com/acme/shop/pull/8, https://github.com/acme/shop/pull/9)\n{END}"
        )),
        "{}",
        drafts[0].body
    );
    assert!(!drafts[0].body.contains("set aside"));
    assert!(matches!(
        events.lock().unwrap().last(),
        Some(EventKind::ReleasePullRequestOpened(ReleasePullRequestOpened {
            repository, version, pull_request: 9, url, note: Some(ReleaseNoteSource::Releaser), ..
        })) if repository.repo() == shop() && version == "1.2.0" && url == "https://github.com/acme/shop/pull/9"
    ));
}

#[tokio::test]
async fn falls_back_on_the_titles_when_the_releasers_note_does_not_check_out() {
    let origin = Origin::new();
    let invented = ReleaseNote {
        sections: vec![NoteSection {
            section: SectionKind::Features,
            lines: vec![line("Carts, and a free pony.", &[8, 41])],
        }],
    };
    let (runner, _, path) = releasing(&origin, invented);
    let (forge, drafts) = opening_release_pull_request(&origin);
    let (circuit, _) = circuit(&origin, forge, artifacts_holding(&path), runner);

    release_run_then_tick(&circuit).await;

    let body = &drafts.lock().unwrap()[0].body;
    assert!(
        body.contains("set aside (the note cites #41, which is not in the release)"),
        "{body}"
    );
    assert!(body.contains(&format!(
        "{START}\n## Features\n\n- add a cart (https://github.com/acme/shop/pull/8)\n\
         - cart totals (https://github.com/acme/shop/pull/9)\n{END}"
    )));
    assert!(!body.contains("pony"));
}

#[tokio::test]
async fn records_why_the_releasers_note_was_set_aside() {
    let origin = Origin::new();
    let invented = ReleaseNote {
        sections: vec![NoteSection {
            section: SectionKind::Features,
            lines: vec![line("Carts, and a free pony.", &[8, 41])],
        }],
    };
    let (runner, _, path) = releasing(&origin, invented);
    let (forge, _) = opening_release_pull_request(&origin);
    let (circuit, events) = circuit(&origin, forge, artifacts_holding(&path), runner);

    release_run_then_tick(&circuit).await;

    assert!(matches!(
        events.lock().unwrap().last(),
        Some(EventKind::ReleasePullRequestOpened(ReleasePullRequestOpened {
            note: Some(ReleaseNoteSource::Titles { reason }), ..
        })) if reason == "the note cites #41, which is not in the release"
    ));
}

#[tokio::test]
async fn lets_a_tick_go_by_while_the_release_run_is_under_way() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    with_merged_since_the_previous_release(&mut forge);
    forge.expect_open_release_pull_request().never();
    let (finish, finished) = tokio::sync::oneshot::channel::<()>();
    let finished = Arc::new(Mutex::new(Some(finished)));
    let mut runner = MockRunner::new();
    runner.expect_release().times(1).returning(move |_| {
        let finished = finished.lock().unwrap().take().unwrap();
        Box::pin(async move {
            let _ = finished.await;
            Err(PortError::Transient("the runner stopped".into()))
        })
    });
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner);
    advance(&circuit, &closed_after_a_release(), "2026-12-13T10:00:00Z").await;

    advance(&circuit, &closed_after_a_release(), "2026-12-13T10:01:00Z").await;

    finish.send(()).unwrap();
    circuit.wait_runs().await;
    assert_eq!(*events.lock().unwrap(), []);
}

#[tokio::test]
async fn starts_again_a_release_run_the_runner_stopped() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    with_merged_since_the_previous_release(&mut forge);
    let mut runner = MockRunner::new();
    runner.expect_release().times(2).returning(|_| {
        Box::pin(std::future::ready(Err(PortError::Transient(
            "the runner stopped".into(),
        ))))
    });
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner);

    release_run_then_tick(&circuit).await;

    circuit.wait_runs().await;
    assert_eq!(*events.lock().unwrap(), []);
}

#[tokio::test]
async fn leaves_a_release_whose_run_failed_stuck_until_a_restart() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    with_merged_since_the_previous_release(&mut forge);
    let runner = runner_ending(RunEnd::Finished {
        outcome: Outcome::Releaser(ReleaserOutcome::Failed {
            reason: "no lockfile tool".into(),
        }),
    });
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner);
    release_run_then_tick(&circuit).await;

    advance(&circuit, &closed_after_a_release(), "2026-12-13T10:02:00Z").await;

    let events = events.lock().unwrap();
    assert!(
        matches!(
            events.as_slice(),
            [EventKind::RunEnded(_), EventKind::MilestoneStuck(_)]
        ),
        "{events:?}"
    );
    assert_eq!(
        events[1],
        EventKind::from(MilestoneStuck {
            repository: (&shop()).into(),
            milestone: "1.2.0".into(),
            reason: "the release run failed: the releaser failed: no lockfile tool".into(),
        })
    );
}

#[tokio::test]
async fn leaves_a_release_whose_run_could_not_start_stuck_with_no_run_ended() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    with_merged_since_the_previous_release(&mut forge);
    let mut runner = MockRunner::new();
    runner.expect_release().times(1).returning(|_| {
        Box::pin(std::future::ready(Err(PortError::Other(
            "cannot start the engine".into(),
        ))))
    });
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner);

    release_run_then_tick(&circuit).await;

    assert_eq!(
        *events.lock().unwrap(),
        [EventKind::from(MilestoneStuck {
            repository: (&shop()).into(),
            milestone: "1.2.0".into(),
            reason: "the release run failed: cannot start the engine".into(),
        })]
    );
}

#[tokio::test]
async fn records_how_the_release_run_ended_and_what_it_cost() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    with_merged_since_the_previous_release(&mut forge);
    let (circuit, events) = circuit(
        &origin,
        forge,
        MockArtifactStore::new(),
        runner_ending(RunEnd::BudgetSpent),
    );

    release_run_then_tick(&circuit).await;

    let events = events.lock().unwrap();
    let Some(EventKind::RunEnded(ended)) = events.first() else {
        panic!("{events:?}");
    };
    assert_eq!(
        *ended,
        RunEnded {
            repository: (&shop()).into(),
            issue: None,
            workspace_id: Some(uuid::Uuid::nil()),
            run_id: ended.run_id.clone(),
            role: "releaser".into(),
            milestone: Some("1.2.0".into()),
            end: "budget_spent".into(),
            outcome: None,
            cost_usd: Some(0.5),
            tokens: 20_000,
            cost_complete: true,
            started_at: at("2026-12-13T10:00:00Z"),
            ended_at: Some(at("2026-12-13T10:00:40Z")),
        }
    );
    assert_eq!(
        events[0].subject(),
        "release/github:acme/shop@1.2.0".to_owned()
    );
}

#[tokio::test]
async fn records_the_end_of_a_release_run_once_when_its_pull_request_opens_a_tick_later() {
    let origin = Origin::new();
    let (runner, _, path) = releasing(&origin, good_note());
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    with_merged_since_the_previous_release(&mut forge);
    let mut refused = false;
    forge
        .expect_open_release_pull_request()
        .times(2)
        .returning(move |_, _| {
            if !refused {
                refused = true;
                return Box::pin(std::future::ready(Err(PortError::Transient(
                    "the forge is down".into(),
                ))));
            }
            Box::pin(std::future::ready(Ok(pull_request(
                9,
                PullRequestState::Open,
            ))))
        });
    let (circuit, events) = circuit(&origin, forge, artifacts_holding(&path), runner);
    advance(&circuit, &closed_after_a_release(), "2026-12-13T10:00:00Z").await;
    circuit.wait_runs().await;
    let refused = circuit
        .advance(
            &config(false),
            &closed_after_a_release(),
            Some(releaser()),
            at("2026-12-13T10:01:00Z"),
            &cause(),
        )
        .await;

    advance(&circuit, &closed_after_a_release(), "2026-12-13T10:02:00Z").await;

    assert!(refused.is_err());
    let ends = events
        .lock()
        .unwrap()
        .iter()
        .filter(|e| matches!(e, EventKind::RunEnded(_)))
        .count();
    assert_eq!(ends, 1);
}

#[tokio::test]
async fn waits_for_a_person_to_merge_the_release_pull_request() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, Some(PullRequestState::Open));
    forge.expect_publish_release().never();
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());

    advance(&circuit, &closed_after_a_release(), "2026-12-13T10:00:00Z").await;

    assert_eq!(*events.lock().unwrap(), []);
}

/// A forge where the release pull request #9 is merged as `m…m`, its body `body`, and which
/// keeps the release it publishes.
fn merged_release_pull_request(origin: &Origin, body: String) -> (MockForge, Kept<ReleaseDraft>) {
    let mut forge = forge_with_tags(origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, Some(PullRequestState::Merged));
    forge
        .expect_merge_commit()
        .returning(|_| Box::pin(std::future::ready(Ok(Some(CommitId("m".repeat(40)))))));
    forge
        .expect_pull_request_body()
        .withf(|id| id.number == 9)
        .returning(move |_| Box::pin(std::future::ready(Ok(body.clone()))));
    let drafts = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&drafts);
    forge.expect_publish_release().returning(move |_, draft| {
        kept.lock().unwrap().push(draft.clone());
        Box::pin(std::future::ready(Ok(
            "https://github.com/acme/shop/releases/v1.2.0".into(),
        )))
    });
    (forge, drafts)
}

#[tokio::test]
async fn publishes_the_note_a_person_left_in_the_release_pull_request() {
    let origin = Origin::new();
    let body = format!(
        "Releases 1.2.0.\r\n\r\n{START}\r\n## Features\r\n\r\n- Carts, reworded.\r\n{END}\r\n"
    );
    let (mut forge, drafts) = merged_release_pull_request(&origin, body);
    forge.expect_merged_pull_requests().never();
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());

    advance(&circuit, &closed_after_a_release(), "2026-12-13T10:00:00Z").await;

    assert_eq!(
        *drafts.lock().unwrap(),
        [ReleaseDraft {
            tag: "v1.2.0".into(),
            target: CommitId("m".repeat(40)),
            notes: "## Features\n\n- Carts, reworded.\n".into(),
        }]
    );
    assert_eq!(
        *events.lock().unwrap(),
        [EventKind::from(ReleasePublished {
            repository: (&shop()).into(),
            version: "1.2.0".into(),
            url: "https://github.com/acme/shop/releases/v1.2.0".into(),
        })]
    );
}

#[tokio::test]
async fn publishes_the_titles_once_the_note_markers_are_gone() {
    let origin = Origin::new();
    let (mut forge, drafts) = merged_release_pull_request(&origin, "Releases 1.2.0.".into());
    forge
        .expect_merged_pull_requests()
        .withf(|_, since| since.as_deref() == Some("v1.1.0"))
        .returning(|_, _| {
            let merged = vec![merged(8, "add a cart"), merged(9, "release 1.2.0")];
            Box::pin(std::future::ready(Ok(merged)))
        });
    let (circuit, _) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());

    advance(&circuit, &closed_after_a_release(), "2026-12-13T10:00:00Z").await;

    assert_eq!(
        drafts.lock().unwrap()[0].notes,
        "## Features\n\n- add a cart (https://github.com/acme/shop/pull/8)\n"
    );
}

#[tokio::test]
async fn does_nothing_once_every_closed_milestone_is_tagged() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0", "v1.2.0"]);
    forge.expect_release_pull_request().never();
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());

    advance(&circuit, &closed_after_a_release(), "2026-12-13T10:00:00Z").await;

    assert_eq!(*events.lock().unwrap(), []);
}

#[tokio::test]
async fn releases_the_lowest_pending_version_first() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &[]);
    forge
        .expect_release_pull_request()
        .withf(|release| release.version.to_string() == "1.1.0")
        .times(1)
        .returning(|_| {
            Box::pin(std::future::ready(Ok(Some(pull_request(
                9,
                PullRequestState::Open,
            )))))
        });
    let (circuit, _) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());

    let advanced = circuit
        .advance(
            &config(false),
            &closed_after_a_release(),
            Some(releaser()),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await;

    assert!(advanced.is_ok());
}

#[tokio::test]
async fn reports_a_milestone_closed_with_open_issues_once() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    let milestones = [
        milestone(1, "1.1.0", false),
        Milestone {
            open_issues: 2,
            ..milestone(2, "1.2.0", false)
        },
    ];
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());
    advance(&circuit, &milestones, "2026-12-13T10:00:00Z").await;

    advance(&circuit, &milestones, "2026-12-13T10:01:00Z").await;

    assert_eq!(
        *events.lock().unwrap(),
        [EventKind::from(MilestoneStuck {
            repository: (&shop()).into(),
            milestone: "1.2.0".into(),
            reason: "closed with 2 open issue(s): not released".into(),
        })]
    );
}

/// A forge where 1.1.0 is released and the default branch's CI is `ci`.
fn complete_milestone_forge(origin: &Origin, ci: CiStatus) -> MockForge {
    let mut forge = forge_with_tags(origin, &["v1.1.0"]);
    forge
        .expect_commit_ci()
        .returning(move |_, _| Box::pin(std::future::ready(Ok(ci))));
    forge
}

/// 1.1.0 released, and 1.2.0, the active milestone, complete.
fn active_complete() -> Vec<Milestone> {
    vec![
        milestone(1, "1.1.0", false),
        milestone(2, "1.2.0", true),
        milestone(3, "1.3.0", true),
    ]
}

#[tokio::test]
async fn auto_release_closes_a_complete_milestone_after_its_grace_delay() {
    let origin = Origin::new();
    let mut forge = complete_milestone_forge(&origin, CiStatus::Green);
    forge
        .expect_close_milestone()
        .withf(|_, id| *id == 2)
        .times(1)
        .returning(|_, _| Box::pin(std::future::ready(Ok(()))));
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());
    circuit
        .advance(
            &config(true),
            &active_complete(),
            Some(releaser()),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    circuit
        .advance(
            &config(true),
            &active_complete(),
            Some(releaser()),
            at("2026-12-13T11:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(
        *events.lock().unwrap(),
        [EventKind::from(MilestoneClosed {
            repository: (&shop()).into(),
            milestone: "1.2.0".into(),
        })]
    );
}

#[tokio::test]
async fn auto_release_waits_for_the_default_branch_to_turn_green() {
    let origin = Origin::new();
    let mut forge = complete_milestone_forge(&origin, CiStatus::Red);
    forge.expect_close_milestone().never();
    let (circuit, _) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());
    circuit
        .advance(
            &config(true),
            &active_complete(),
            Some(releaser()),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    let advanced = circuit
        .advance(
            &config(true),
            &active_complete(),
            Some(releaser()),
            at("2026-12-13T12:00:00Z"),
            &cause(),
        )
        .await;

    assert!(advanced.is_ok());
}

#[tokio::test]
async fn auto_release_restarts_the_grace_delay_when_work_comes_back() {
    let origin = Origin::new();
    let mut forge = complete_milestone_forge(&origin, CiStatus::Green);
    forge.expect_close_milestone().never();
    let reopened: Vec<_> = active_complete()
        .into_iter()
        .map(|m| Milestone {
            open_issues: u32::from(m.id == 2),
            ..m
        })
        .collect();
    let (circuit, _) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());
    for (milestones, now) in [
        (active_complete(), "2026-12-13T10:00:00Z"),
        (reopened, "2026-12-13T10:30:00Z"),
    ] {
        circuit
            .advance(
                &config(true),
                &milestones,
                Some(releaser()),
                at(now),
                &cause(),
            )
            .await
            .unwrap();
    }

    let advanced = circuit
        .advance(
            &config(true),
            &active_complete(),
            Some(releaser()),
            at("2026-12-13T11:00:00Z"),
            &cause(),
        )
        .await;

    assert!(advanced.is_ok());
}

#[tokio::test]
async fn without_auto_release_a_complete_milestone_waits_for_a_person() {
    let origin = Origin::new();
    let mut forge = complete_milestone_forge(&origin, CiStatus::Green);
    forge.expect_close_milestone().never();
    let (circuit, _) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());
    circuit
        .advance(
            &config(false),
            &active_complete(),
            Some(releaser()),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    let advanced = circuit
        .advance(
            &config(false),
            &active_complete(),
            Some(releaser()),
            at("2026-12-14T10:00:00Z"),
            &cause(),
        )
        .await;

    assert!(advanced.is_ok());
}
