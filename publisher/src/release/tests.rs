use std::num::NonZeroU32;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use domain::config::{AutoRelease, RepositoryConfig};
use domain::event::{
    EventKind, MilestoneClosed, MilestoneStuck, ReleasePublished, ReleasePullRequestOpened,
};
use domain::ports::PortError;
use domain::ports::artifacts::MockArtifactStore;
use domain::ports::event_log::MockEventLog;
use domain::ports::forge::{CiStatus, MergedPullRequest, PullRequestState, ReleaseDraft};
use domain::ports::runner::MockRunner;
use domain::run::{Bundle, CommitId};
use domain::ticket::Milestone;

use super::ReleaseCircuit;
use crate::Publisher;
use crate::testing::{Kept, MockForge, Origin, cause, pull_request, recorded_events, shop};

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

/// A release run of 1.2.0 that ends with the bundle of one commit on the release branch.
fn releasing(origin: &Origin) -> (MockRunner, Bundle, PathBuf) {
    let head = origin.head("main").unwrap();
    let (path, bundle) = origin.bundle(&head, "fournil/release-1.2.0", "VERSION", "1.2.0\n");
    let mut runner = MockRunner::new();
    let returned = bundle.clone();
    runner
        .expect_release()
        .withf(move |spec| {
            spec.version.to_string() == "1.2.0"
                && spec.target.checkout == "main"
                && spec.target.base == head
                && spec.target.repo == shop()
        })
        .times(1)
        .returning(move |_| Box::pin(std::future::ready(Ok(returned.clone()))));
    (runner, bundle, path)
}

#[tokio::test]
async fn opens_the_release_pull_request_of_a_closed_milestone() {
    let origin = Origin::new();
    let (runner, bundle, path) = releasing(&origin);
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    forge
        .expect_open_release_pull_request()
        .withf(|release, draft| {
            release.branch() == "fournil/release-1.2.0" && draft.title == "release 1.2.0"
        })
        .times(1)
        .returning(|_, _| {
            Box::pin(std::future::ready(Ok(pull_request(
                9,
                PullRequestState::Open,
            ))))
        });
    let (circuit, events) = circuit(&origin, forge, artifacts_holding(&path), runner);

    circuit
        .advance(
            &config(false),
            &closed_after_a_release(),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(origin.head("fournil/release-1.2.0"), Some(bundle.tip));
    assert!(matches!(
        events.lock().unwrap().last(),
        Some(EventKind::ReleasePullRequestOpened(ReleasePullRequestOpened {
            repository, version, pull_request: 9, url, ..
        })) if repository.repo() == shop() && version == "1.2.0" && url == "https://github.com/acme/shop/pull/9"
    ));
}

#[tokio::test]
async fn waits_for_a_person_to_merge_the_release_pull_request() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, Some(PullRequestState::Open));
    forge.expect_publish_release().never();
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());

    circuit
        .advance(
            &config(false),
            &closed_after_a_release(),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(*events.lock().unwrap(), []);
}

#[tokio::test]
async fn tags_the_merge_commit_and_publishes_notes_since_the_previous_release() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, Some(PullRequestState::Merged));
    forge
        .expect_merge_commit()
        .returning(|_| Box::pin(std::future::ready(Ok(Some(CommitId("m".repeat(40)))))));
    forge
        .expect_merged_pull_requests()
        .withf(|_, since| since.as_deref() == Some("v1.1.0"))
        .returning(|_, _| {
            let merged = [(8, "add a cart"), (9, "release 1.2.0")].map(|(number, title)| {
                MergedPullRequest {
                    number,
                    title: title.into(),
                    labels: vec!["enhancement".into()],
                    url: format!("https://github.com/acme/shop/pull/{number}"),
                }
            });
            Box::pin(std::future::ready(Ok(merged.to_vec())))
        });
    let drafts = Arc::new(Mutex::new(Vec::new()));
    let kept = Arc::clone(&drafts);
    forge.expect_publish_release().returning(move |_, draft| {
        kept.lock().unwrap().push(draft.clone());
        Box::pin(std::future::ready(Ok(
            "https://github.com/acme/shop/releases/v1.2.0".into(),
        )))
    });
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());

    circuit
        .advance(
            &config(false),
            &closed_after_a_release(),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(
        *drafts.lock().unwrap(),
        [ReleaseDraft {
            tag: "v1.2.0".into(),
            target: CommitId("m".repeat(40)),
            notes: "## Features\n\n- add a cart (https://github.com/acme/shop/pull/8)\n".into(),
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
async fn does_nothing_once_every_closed_milestone_is_tagged() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0", "v1.2.0"]);
    forge.expect_release_pull_request().never();
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner_never());

    circuit
        .advance(
            &config(false),
            &closed_after_a_release(),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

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
    circuit
        .advance(
            &config(false),
            &milestones,
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    circuit
        .advance(
            &config(false),
            &milestones,
            at("2026-12-13T10:01:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(
        *events.lock().unwrap(),
        [EventKind::from(MilestoneStuck {
            repository: (&shop()).into(),
            milestone: "1.2.0".into(),
            reason: "closed with 2 open issue(s): not released".into(),
        })]
    );
}

#[tokio::test]
async fn leaves_a_release_whose_script_failed_stuck_until_a_restart() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    let mut runner = MockRunner::new();
    runner.expect_release().times(1).returning(|_| {
        Box::pin(std::future::ready(Err(PortError::Other(
            "error: the working tree is not clean".into(),
        ))))
    });
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner);
    circuit
        .advance(
            &config(false),
            &closed_after_a_release(),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    circuit
        .advance(
            &config(false),
            &closed_after_a_release(),
            at("2026-12-13T10:01:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    assert_eq!(
        *events.lock().unwrap(),
        [EventKind::from(MilestoneStuck {
            repository: (&shop()).into(),
            milestone: "1.2.0".into(),
            reason: "scripts/release.sh failed: error: the working tree is not clean".into(),
        })]
    );
}

#[tokio::test]
async fn passes_on_a_runner_that_could_not_be_reached() {
    let origin = Origin::new();
    let mut forge = forge_with_tags(&origin, &["v1.1.0"]);
    with_release_pull_request(&mut forge, None);
    let mut runner = MockRunner::new();
    runner
        .expect_release()
        .returning(|_| Box::pin(std::future::ready(Err(PortError::Transient("busy".into())))));
    let (circuit, events) = circuit(&origin, forge, MockArtifactStore::new(), runner);

    let advanced = circuit
        .advance(
            &config(false),
            &closed_after_a_release(),
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await;

    assert!(matches!(advanced, Err(PortError::Transient(_))));
    assert_eq!(*events.lock().unwrap(), []);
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
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    circuit
        .advance(
            &config(true),
            &active_complete(),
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
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    let advanced = circuit
        .advance(
            &config(true),
            &active_complete(),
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
            .advance(&config(true), &milestones, at(now), &cause())
            .await
            .unwrap();
    }

    let advanced = circuit
        .advance(
            &config(true),
            &active_complete(),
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
            at("2026-12-13T10:00:00Z"),
            &cause(),
        )
        .await
        .unwrap();

    let advanced = circuit
        .advance(
            &config(false),
            &active_complete(),
            at("2026-12-14T10:00:00Z"),
            &cause(),
        )
        .await;

    assert!(advanced.is_ok());
}
