use std::future::Future;
use std::sync::{Arc, Mutex};

use std::collections::BTreeMap;

use domain::budget::{Amount, Budget, Tokens, Unit, Usage};
use domain::config::OperatorConfig;
use domain::event::{
    Cause, DailyBudgetExceeded, EventId, EventKind, MilestoneBudgetExceeded, MilestoneStuck,
    QuestionsPosted, ReplyReceived, RunEnded, RunStarted, Source, TicketBudgetExceeded,
    TicketEscalated, TicketMoved, ticket_version,
};
use domain::lifecycle::{Next, Trigger};
use domain::observation::{Dependency, RepositoryObservation, Snapshot, TicketObservation};
use domain::outcome::{AuthorOutcome, Outcome, ReviewComment, Role, SpecCheckOutcome, Verdict};
use domain::ports::PortResult;
use domain::ports::artifacts::MockArtifactStore;
use domain::ports::event_log::MockEventLog;
use domain::ports::forge::{
    ChangeRequest, ChangeRequests, CiFailure, CiStatus, PullRequest, PullRequestDraft,
    PullRequestId, PullRequestState, Repositories, RepositoryInfo, Tickets,
};
use domain::ports::runner::MockRunner;
use domain::release::Release;
use domain::repo::{ForgeId, RepoRef};
use domain::run::{
    Bundle, Charge, CommitId, Feedback, GitRemote, Manifest, Model, ModelAccess, RunEnd, RunId,
    RunInput, RunModel, RunSpec, SessionId, Usd,
};
use domain::secret::Secret;
use domain::ticket::{
    Access, Account, Comment, DependencyStatus, Issue, IssueNumber, Milestone, ProfileLabel,
    TicketDraft, TicketId, TicketState,
};
use domain::workspace::{Defaults, Directory, ModelChoice, Profile, Stay, Workspace};
use uuid::Uuid;

use crate::ports::{
    Changes, MockPublisher, MockReleaseCircuit, MockReviewer, MockWorkspaces, Publication,
    Unavailable, Update,
};
use crate::{Ports, Scheduler, comments};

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
        fn milestones(&self, repo: &RepoRef) -> impl Future<Output = PortResult<Vec<Milestone>>> + Send;
    }

    impl ChangeRequests for Forge {
        fn remote(&self, repo: &RepoRef) -> impl Future<Output = PortResult<GitRemote>> + Send;
        fn pull_request(&self, ticket: &TicketId) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
        fn open_pull_request(&self, ticket: &TicketId, draft: &PullRequestDraft) -> impl Future<Output = PortResult<PullRequest>> + Send;
        fn ci_failures(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<Vec<CiFailure>>> + Send;
        fn rerun_ci(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<()>> + Send;
        fn release_pull_request(&self, release: &Release) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
        fn open_release_pull_request(&self, release: &Release, draft: &PullRequestDraft) -> impl Future<Output = PortResult<PullRequest>> + Send;
        fn pull_request_body(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<String>> + Send;
        fn post_verdict(&self, pull_request: &PullRequestId, run: &RunId, verdict: &Verdict) -> impl Future<Output = PortResult<()>> + Send;
        fn enable_auto_merge(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<()>> + Send;
    }

    impl Repositories for Forge {
        fn repository(&self, repo: &RepoRef) -> impl Future<Output = PortResult<RepositoryInfo>> + Send;
        fn repositories(&self, forge: &ForgeId, namespace: &str) -> impl Future<Output = PortResult<Vec<RepositoryInfo>>> + Send;
    }
}

type TestScheduler = Scheduler<
    MockForge,
    MockRunner,
    MockArtifactStore,
    MockEventLog,
    MockPublisher,
    MockReviewer,
    MockReleaseCircuit,
    MockWorkspaces,
>;

/// Everything the scheduler did in one tick, as its ports saw it.
#[derive(Debug, Default)]
struct Calls {
    labels: Vec<(TicketId, TicketState)>,
    comments: Vec<(TicketId, String)>,
    closed: Vec<TicketId>,
    started: Vec<RunSpec>,
    reviews: Vec<(RunId, Amount, usize)>,
    /// The model and profile of each review started.
    reviewed_with: Vec<(Model, Charge)>,
    cancelled: Vec<RunId>,
    events: Vec<EventKind>,
    /// The chain of every event and of every call to the publisher or the release circuit.
    chains: Vec<Cause>,
    published: Vec<RunId>,
    verdicts: Vec<(RunId, Verdict)>,
    auto_merged: Vec<PullRequestId>,
    reruns: Vec<PullRequestId>,
    releases: Vec<RepoRef>,
    /// What each release step may start a release run with.
    releasers: Vec<Option<(Model, Amount, Uuid)>>,
}

impl Calls {
    fn label(&self) -> Option<TicketState> {
        self.labels.last().map(|(_, state)| *state)
    }

    fn started_one(&self) -> &RunSpec {
        assert_eq!(self.started.len(), 1, "runs started: {:?}", self.started);
        &self.started[0]
    }

    fn ended(&self) -> Vec<&RunEnded> {
        self.events
            .iter()
            .filter_map(|e| match e {
                EventKind::RunEnded(ended) => Some(ended),
                _ => None,
            })
            .collect()
    }

    fn needs_human(&self) -> Option<&str> {
        self.events.iter().find_map(|e| match e {
            EventKind::TicketEscalated(TicketEscalated { reason, .. }) => Some(reason.as_str()),
            _ => None,
        })
    }
}

/// The forges, the artifact store and the runner as one tick finds them.
struct World {
    config: OperatorConfig,
    directory: Directory,
    /// The models of the workspace's providers that cannot run, and why.
    unavailable: BTreeMap<String, Unavailable>,
    /// The models with no price.
    unpriced: Vec<String>,
    snapshot: Snapshot,
    manifests: Vec<Manifest>,
    active: Vec<RunId>,
    publication: Publication,
    update: Update,
    changes: Changes,
    required_check: bool,
    ci_failures: Vec<CiFailure>,
    open_pull_request: Option<PullRequest>,
}

fn workspace_id() -> Uuid {
    Uuid::from_u128(0x5e)
}

fn provider() -> Uuid {
    Uuid::from_u128(0xa1)
}

fn choice(model: &str) -> ModelChoice {
    ModelChoice {
        provider: provider(),
        model: model.into(),
    }
}

fn dollars(per_ticket: f64) -> Budget {
    Budget {
        unit: Unit::Usd,
        per_ticket: Amount::Usd(Usd(per_ticket)),
        attempts: 3.try_into().unwrap(),
        daily: None,
        per_milestone: None,
    }
}

fn charge(profile: Option<&str>) -> Charge {
    Charge {
        workspace: workspace_id(),
        profile: profile.map(str::to_owned),
    }
}

/// The workspace holding a repository since the day before the tickets were ready.
fn held() -> Stay {
    Stay {
        workspace: workspace_id(),
        since: ready_at() - jiff::SignedDuration::from_hours(24),
    }
}

/// One workspace holding both repositories of the `shop` project, with its defaults set.
fn directory() -> Directory {
    let defaults = Defaults {
        models: [
            (Role::SpecCheck, choice("haiku")),
            (Role::Author, choice("opus")),
            (Role::Reviewer, choice("sonnet")),
            (Role::Releaser, choice("opus")),
        ]
        .into(),
        budget: dollars(10.0),
        per_release: Amount::Usd(Usd(5.0)),
    };
    let workspace = Workspace {
        id: workspace_id(),
        defaults: Some(defaults),
        profiles: BTreeMap::new(),
    };
    Directory {
        holders: [(shop(), held()), (auth(), held())].into(),
        workspaces: [(workspace_id(), workspace)].into(),
    }
}

fn shop() -> RepoRef {
    RepoRef::new("github", "acme/shop")
}

fn auth() -> RepoRef {
    RepoRef::new("corp", "platform/auth")
}

fn ready_at() -> jiff::Timestamp {
    "2026-12-13T08:00:00Z".parse().unwrap()
}

fn at(minutes: i64) -> jiff::Timestamp {
    ready_at() + jiff::SignedDuration::from_mins(minutes)
}

fn now() -> jiff::Timestamp {
    at(120)
}

fn milestone(id: u64, title: &str) -> Milestone {
    Milestone {
        id,
        title: title.into(),
        open: true,
        open_issues: 1,
        closed_issues: 0,
    }
}

fn account(login: &str, access: Access) -> Account {
    Account {
        login: login.into(),
        access,
    }
}

fn ticket(issue: u64) -> TicketId {
    TicketId {
        repo: shop(),
        issue: IssueNumber(issue),
    }
}

fn observed(issue: u64, state: TicketState) -> TicketObservation {
    TicketObservation {
        issue: Issue {
            ticket: ticket(issue),
            title: "Add a cart".into(),
            body: "Users keep items for later.".into(),
            author: account("ada", Access::Read),
            state,
            ready_by: Some(account("grace", Access::Write)),
            ready_at: Some(ready_at()),
            milestone: Some(milestone(1, "1.2.0")),
            depends_on: vec![],
            unresolved_depends_on: vec![],
            profile_labels: vec![],
        },
        dependencies: vec![],
        comments: vec![],
        pull_request: None,
    }
}

fn with_pull_request(mut observation: TicketObservation, pr: PullRequest) -> TicketObservation {
    observation.pull_request = Some(pr);
    observation
}

fn pull_request(ci: CiStatus) -> PullRequest {
    PullRequest {
        id: PullRequestId {
            repo: shop(),
            number: 100,
        },
        url: "https://github.com/acme/shop/pull/100".into(),
        head: CommitId("tip".into()),
        state: PullRequestState::Open,
        ci,
        change_requests: vec![],
        auto_merge: false,
    }
}

fn change_request(minute: i64, comments: Vec<ReviewComment>) -> ChangeRequest {
    ChangeRequest {
        author: account("grace", Access::Write),
        comments,
        submitted_at: at(minute),
    }
}

fn run(id: &str, role: Role, minute: i64, end: impl Into<Option<RunEnd>>) -> Manifest {
    let end = end.into();
    Manifest {
        run: RunId(id.into()),
        ticket: ticket(1),
        role,
        milestone: Some("1.2.0".into()),
        charge: Some(charge(None)),
        model: Model("m".into()),
        base: CommitId(format!("{id}-base")),
        mirrors: vec![],
        session: Some(SessionId(format!("{id}-session"))),
        usage: Usage {
            tokens: Tokens(1000),
            cost: Some(Usd(1.0)),
        },
        started_at: at(minute),
        ended_at: end.as_ref().map(|_| at(minute + 5)),
        end,
        bundle: None,
    }
}

fn finished(outcome: Outcome) -> RunEnd {
    RunEnd::Finished { outcome }
}

fn authored(outcome: AuthorOutcome) -> RunEnd {
    finished(Outcome::Author(outcome))
}

fn done_run(id: &str, minute: i64) -> Manifest {
    let mut done = run(
        id,
        Role::Author,
        minute,
        authored(AuthorOutcome::Done {
            summary: "added the cart".into(),
        }),
    );
    done.bundle = Some(Bundle {
        base: CommitId("main-head".into()),
        tip: CommitId("tip".into()),
    });
    done
}

fn failed_run(id: &str, minute: i64) -> Manifest {
    run(
        id,
        Role::Author,
        minute,
        authored(AuthorOutcome::Failed {
            reason: "tests fail".into(),
        }),
    )
}

fn reviewed(id: &str, minute: i64, verdict: Verdict) -> Manifest {
    run(
        id,
        Role::Reviewer,
        minute,
        Some(finished(Outcome::Reviewer(verdict))),
    )
}

fn comment(id: u64, author: Account, minute: i64, body: &str) -> Comment {
    Comment {
        id,
        author,
        body: body.into(),
        created_at: at(minute),
    }
}

fn config() -> OperatorConfig {
    serde_json::from_value(serde_json::json!({
        "forges": {
            "github": {"kind": "github", "app_id": 1, "private_key_file": "/k.pem"},
            "corp": {"kind": "gitlab", "url": "https://gitlab.corp.example", "token_file": "/t"},
        },
        "projects": [
            {
                "name": "shop",
                "repositories": [
                    {"forge": "github", "path": "acme/shop", "auto_merge": true},
                    {"forge": "corp", "path": "platform/auth"},
                ],
            },
            {"name": "blog", "repositories": [{"forge": "github", "path": "acme/blog"}]},
        ],
        "timing": {"reminder_interval": "1h", "ci_timeout": "30m", "stuck_after": "1h"},
        "state_dir": "/var/lib/fournil",
        "database": {"url": "postgres://fournil@localhost/fournil"},
    }))
    .unwrap()
}

fn runs(world: &World, calls: &Arc<Mutex<Calls>>) -> (MockRunner, MockArtifactStore) {
    let mut runner = MockRunner::new();
    let active = world.active.clone();
    runner.expect_list_active().returning(move || {
        let active = active.clone();
        Box::pin(async move { Ok(active) })
    });
    let c = calls.clone();
    runner.expect_start().returning(move |spec| {
        c.lock().unwrap().started.push(spec);
        Box::pin(async { Ok(()) })
    });
    let c = calls.clone();
    runner.expect_cancel().returning(move |run| {
        c.lock().unwrap().cancelled.push(run.clone());
        Box::pin(async { Ok(()) })
    });

    let mut artifacts = MockArtifactStore::new();
    let manifests = world.manifests.clone();
    artifacts.expect_manifests().returning(move |ticket| {
        let found: Vec<_> = manifests
            .iter()
            .filter(|m| m.ticket == *ticket)
            .cloned()
            .collect();
        Box::pin(async move { Ok(found) })
    });
    let manifests = world.manifests.clone();
    artifacts.expect_manifest().returning(move |run| {
        let found = manifests.iter().find(|m| m.run == *run).cloned();
        Box::pin(async move { Ok(found) })
    });
    let manifests = world.manifests.clone();
    artifacts.expect_manifests_since().returning(move |since| {
        let found: Vec<_> = manifests
            .iter()
            .filter(|m| m.started_at >= since)
            .cloned()
            .collect();
        Box::pin(async move { Ok(found) })
    });
    let manifests = world.manifests.clone();
    artifacts
        .expect_milestone_manifests()
        .returning(move |repo, title| {
            let found: Vec<_> = manifests
                .iter()
                .filter(|m| m.ticket.repo == *repo && m.milestone.as_deref() == Some(title))
                .cloned()
                .collect();
            Box::pin(async move { Ok(found) })
        });
    (runner, artifacts)
}

/// Every call of the ports succeeds, answers from the world, and lands in the shared calls.
fn ports(world: &World, calls: &Arc<Mutex<Calls>>) -> (MockForge, MockRunner, MockArtifactStore) {
    let mut forge = MockForge::new();
    let c = calls.clone();
    forge.expect_set_state().returning(move |ticket, state| {
        c.lock().unwrap().labels.push((ticket.clone(), state));
        Box::pin(async { Ok(()) })
    });
    let c = calls.clone();
    forge.expect_comment().returning(move |ticket, body| {
        c.lock()
            .unwrap()
            .comments
            .push((ticket.clone(), body.to_owned()));
        let posted = comment(999, account("fournil", Access::Write), 120, body);
        Box::pin(async move { Ok(posted) })
    });
    let c = calls.clone();
    forge.expect_close().returning(move |ticket| {
        c.lock().unwrap().closed.push(ticket.clone());
        Box::pin(async { Ok(()) })
    });
    forge.expect_remote().returning(|repo| {
        let remote = GitRemote {
            url: format!("https://example.com/{}.git", repo.path),
            username: "x-access-token".into(),
            token: Secret::new("t"),
        };
        Box::pin(async move { Ok(remote) })
    });
    let required_check = world.required_check;
    forge.expect_repository().returning(move |repo| {
        let info = RepositoryInfo {
            repo: repo.clone(),
            description: None,
            default_branch: "main".into(),
            default_head: CommitId("main-head".into()),
            required_check,
        };
        Box::pin(async move { Ok(info) })
    });
    forge
        .expect_repositories()
        .returning(|_, _| Box::pin(async { Ok(vec![]) }));
    let open = world.open_pull_request.clone();
    forge.expect_pull_request().returning(move |_| {
        let open = open.clone();
        Box::pin(async move { Ok(open) })
    });
    let failures = world.ci_failures.clone();
    forge.expect_ci_failures().returning(move |_| {
        let failures = failures.clone();
        Box::pin(async move { Ok(failures) })
    });

    let (runner, artifacts) = runs(world, calls);
    (forge, runner, artifacts)
}

fn components(
    world: &World,
    calls: &Arc<Mutex<Calls>>,
) -> (
    MockEventLog,
    MockPublisher,
    MockReviewer,
    MockReleaseCircuit,
    MockWorkspaces,
) {
    let mut events = MockEventLog::new();
    let c = calls.clone();
    events
        .expect_append()
        .withf(|event| event.source == Source::Scheduler)
        .returning(move |event| {
            let mut calls = c.lock().unwrap();
            calls.events.push(event.kind.clone());
            calls.chains.push(event.cause.clone());
            Box::pin(async { Ok(EventId::generate()) })
        });

    let mut publisher = MockPublisher::new();
    let publication = world.publication.clone();
    let c = calls.clone();
    publisher.expect_publish().returning(move |_, run, cause| {
        let mut calls = c.lock().unwrap();
        calls.published.push(run.run.clone());
        calls.chains.push(cause.clone());
        let publication = publication.clone();
        Box::pin(async move { Ok(publication) })
    });
    let update = world.update.clone();
    publisher.expect_update().returning(move |_, _, _| {
        let update = update.clone();
        Box::pin(async move { Ok(update) })
    });
    let changes = world.changes.clone();
    publisher.expect_changes().returning(move |_| {
        let changes = changes.clone();
        Box::pin(async move { Ok(changes) })
    });
    let c = calls.clone();
    publisher
        .expect_post_verdict()
        .returning(move |_, _, run, verdict, cause| {
            let mut calls = c.lock().unwrap();
            calls.verdicts.push((run.clone(), verdict.clone()));
            calls.chains.push(cause.clone());
            Box::pin(async { Ok(()) })
        });
    let c = calls.clone();
    publisher
        .expect_enable_auto_merge()
        .returning(move |_, pr, _| {
            c.lock().unwrap().auto_merged.push(pr.clone());
            Box::pin(async { Ok(()) })
        });
    let c = calls.clone();
    publisher.expect_rerun_ci().returning(move |_, pr, _| {
        c.lock().unwrap().reruns.push(pr.clone());
        Box::pin(async { Ok(()) })
    });

    let mut reviewer = MockReviewer::new();
    let c = calls.clone();
    reviewer
        .expect_start()
        .returning(move |run, _, _, allotment, charge, mirrors| {
            let mut calls = c.lock().unwrap();
            calls.reviews.push((run, allotment.budget, mirrors.len()));
            calls.reviewed_with.push((allotment.model.id, charge));
            Box::pin(async { Ok(()) })
        });

    let mut releases = MockReleaseCircuit::new();
    let c = calls.clone();
    releases
        .expect_advance()
        .returning(move |repository, _, releaser, _, cause| {
            let mut calls = c.lock().unwrap();
            calls.releases.push(repository.repo());
            calls
                .releasers
                .push(releaser.map(|r| (r.allotment.model.id, r.allotment.budget, r.workspace)));
            calls.chains.push(cause.clone());
            Box::pin(async { Ok(()) })
        });

    let mut workspaces = MockWorkspaces::new();
    let directory = world.directory.clone();
    workspaces.expect_directory().returning(move || {
        let directory = directory.clone();
        Box::pin(async move { Ok(directory) })
    });
    let unavailable = world.unavailable.clone();
    let unpriced = world.unpriced.clone();
    workspaces.expect_model().returning(move |_, choice| {
        let model = match unavailable.get(&choice.model) {
            Some(unavailable) => Err(unavailable.clone()),
            None => Ok(RunModel {
                id: Model(choice.model.clone()),
                access: ModelAccess::AnthropicApiKey(Secret::new("sk-test")),
                prices: (!unpriced.contains(&choice.model))
                    .then(|| domain::run::Prices::flat(5.0, 25.0)),
            }),
        };
        Box::pin(async move { Ok(model) })
    });
    (events, publisher, reviewer, releases, workspaces)
}

impl World {
    fn new() -> Self {
        let repository = |repo| RepositoryObservation {
            repo,
            milestones: vec![milestone(1, "1.2.0"), milestone(2, "1.3.0")],
            tickets: vec![],
            unreadable: vec![],
        };
        Self {
            config: config(),
            directory: directory(),
            unavailable: BTreeMap::new(),
            unpriced: vec![],
            snapshot: Snapshot {
                taken_at: now(),
                cause: Cause::start(),
                repositories: vec![repository(shop()), repository(auth())],
                unreachable: vec![],
            },
            manifests: vec![],
            active: vec![],
            publication: Publication::Opened(pull_request(CiStatus::Pending { since: now() })),
            update: Update::UpToDate,
            changes: Changes {
                files: vec!["src/cart.rs".into()],
                lines: 40,
            },
            required_check: true,
            ci_failures: vec![],
            open_pull_request: None,
        }
    }

    fn with(mut self, observation: TicketObservation) -> Self {
        let repo = observation.issue.ticket.repo.clone();
        self.snapshot
            .repositories
            .iter_mut()
            .find(|r| r.repo == repo)
            .unwrap()
            .tickets
            .push(observation);
        self
    }

    fn runs(mut self, manifests: impl IntoIterator<Item = Manifest>) -> Self {
        self.manifests.extend(manifests);
        self
    }

    fn alive(mut self, run: &str) -> Self {
        self.active.push(RunId(run.into()));
        self
    }

    fn scheduler(self) -> (TestScheduler, Arc<Mutex<Calls>>) {
        let calls = Arc::new(Mutex::new(Calls::default()));
        let (forge, runner, artifacts) = ports(&self, &calls);
        let (events, publisher, reviewer, releases, workspaces) = components(&self, &calls);
        let ports = Ports {
            forge,
            runner,
            artifacts,
            events,
            publisher,
            reviewer,
            releases,
            workspaces,
        };
        (Scheduler::new(ports, self.config), calls)
    }

    async fn tick(self) -> Calls {
        self.ticks(1).await
    }

    /// Ticks the same scheduler `count` times on the same snapshot.
    async fn ticks(self, count: usize) -> Calls {
        let snapshot = self.snapshot.clone();
        let (mut scheduler, calls) = self.scheduler();
        for _ in 0..count {
            scheduler.tick(&snapshot).await;
        }
        drop(scheduler);
        Arc::try_unwrap(calls).unwrap().into_inner().unwrap()
    }

    /// Ticks once the workspace's defaults changed to `budget`.
    async fn tick_under(mut self, budget: Budget) -> Calls {
        *self.budget() = budget;
        self.tick().await
    }

    fn workspace(&mut self) -> &mut Workspace {
        self.directory.workspaces.get_mut(&workspace_id()).unwrap()
    }

    fn defaults(&mut self) -> &mut Defaults {
        self.workspace().defaults.as_mut().unwrap()
    }

    /// The budget of the workspace's defaults.
    fn budget(&mut self) -> &mut Budget {
        &mut self.defaults().budget
    }

    fn profile(mut self, name: &str, models: &[(Role, &str)], budget: Budget) -> Self {
        let profile = Profile {
            models: models
                .iter()
                .map(|(role, model)| (*role, choice(model)))
                .collect(),
            budget,
        };
        self.workspace().profiles.insert(name.into(), profile);
        self
    }
}

/// A token budget of `per_ticket`, the rest as the world's.
fn tokens(per_ticket: u64) -> Budget {
    Budget {
        unit: Unit::Tokens,
        per_ticket: Amount::Tokens(Tokens(per_ticket)),
        attempts: 3.try_into().unwrap(),
        daily: None,
        per_milestone: None,
    }
}

/// A `fournil::profile::<name>` label applied by `by`.
fn label(name: &str, by: Access) -> ProfileLabel {
    ProfileLabel {
        name: name.into(),
        applied_by: Some(account("grace", by)),
    }
}

fn labelled(mut observation: TicketObservation, labels: &[ProfileLabel]) -> TicketObservation {
    observation.issue.profile_labels = labels.to_vec();
    observation
}

fn unpriced(mut run: Manifest) -> Manifest {
    run.usage.cost = None;
    run
}

mod trust {
    use super::*;

    #[tokio::test]
    async fn leaves_alone_an_issue_readied_by_someone_without_triage_access() {
        let mut issue = observed(1, TicketState::Ready);
        issue.issue.ready_by = Some(account("passer-by", Access::Read));

        let calls = World::new().with(issue).tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn leaves_alone_an_issue_without_a_milestone_whatever_its_label() {
        let mut issue = observed(1, TicketState::Queued);
        issue.issue.milestone = None;

        let calls = World::new().with(issue).tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started.len(), 0);
    }
}

mod ready {
    use super::*;

    #[tokio::test]
    async fn keeps_the_spec_check_off_the_broker() {
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.config.projects[0].broker = true;

        let calls = world.tick().await;

        assert_eq!(calls.started_one().broker_project, None);
    }

    #[tokio::test]
    async fn starts_a_spec_check_from_the_ticket_on_the_default_branch() {
        let world = World::new().with(observed(1, TicketState::Ready));

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::SpecCheck));
        let spec = calls.started_one();
        assert_eq!(spec.role, Role::SpecCheck);
        assert_eq!(spec.model.id, Model("haiku".into()));
        assert_eq!(spec.resume, None);
        assert_eq!(spec.milestone.as_deref(), Some("1.2.0"));
        assert_eq!(spec.workspace.target.base, CommitId("main-head".into()));
        assert_eq!(spec.workspace.target.checkout, "main-head");
        assert!(matches!(spec.input, RunInput::Ticket(_)));
    }

    #[tokio::test]
    async fn records_the_move_then_the_run_it_started() {
        let world = World::new().with(observed(1, TicketState::Ready));

        let calls = world.tick().await;

        let run = calls.started_one().run.clone();
        assert_eq!(
            calls.events,
            [
                EventKind::from(TicketMoved::new(
                    &ticket(1),
                    None,
                    ticket_version(now(), 1),
                    TicketState::Ready,
                    Trigger::SpecCheckStarted,
                    Next::To(TicketState::SpecCheck),
                )),
                EventKind::from(RunStarted {
                    ticket: (&ticket(1)).into(),
                    workspace_id: Some(workspace_id()),
                    run_id: run.0,
                    role: "spec_check".into(),
                    model: "haiku".into(),
                    base: "main-head".into(),
                    resumed_session: None,
                    profile: None,
                    title: Some("Add a cart".into()),
                }),
            ]
        );
    }

    #[tokio::test]
    async fn mirrors_the_other_repositories_of_the_project_only() {
        let world = World::new().with(observed(1, TicketState::Ready));

        let calls = world.tick().await;

        let mirrors: Vec<_> = calls
            .started_one()
            .workspace
            .mirrors
            .iter()
            .map(|m| m.repo.clone())
            .collect();
        assert_eq!(mirrors, [auth()]);
    }

    #[tokio::test]
    async fn mirrors_no_repository_of_the_project_another_workspace_holds() {
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.directory.holders.insert(
            auth(),
            Stay {
                workspace: Uuid::from_u128(0xbe),
                ..held()
            },
        );

        let calls = world.tick().await;

        assert_eq!(calls.started_one().workspace.mirrors, []);
    }

    #[tokio::test]
    async fn stops_the_run_of_an_earlier_start_and_starts_from_scratch() {
        let earlier = run("earlier", Role::Author, -60, None);
        let world = World::new()
            .with(observed(1, TicketState::Ready))
            .runs([earlier])
            .alive("earlier");

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("earlier".into())]);
        assert_eq!(calls.started_one().role, Role::SpecCheck);
        assert_eq!(calls.started_one().resume, None);
    }
}

mod spec_check {
    use super::*;

    fn spec_run(outcome: SpecCheckOutcome) -> Manifest {
        run(
            "spec",
            Role::SpecCheck,
            1,
            Some(finished(Outcome::SpecCheck(outcome))),
        )
    }

    #[tokio::test]
    async fn waits_for_a_spec_check_still_running() {
        let world = World::new()
            .with(observed(1, TicketState::SpecCheck))
            .runs([run("spec", Role::SpecCheck, 1, None)])
            .alive("spec");

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn starts_the_spec_check_again_when_it_died_with_fournil() {
        let world = World::new()
            .with(observed(1, TicketState::SpecCheck))
            .runs([run("spec", Role::SpecCheck, 1, None)]);

        let calls = world.tick().await;

        assert_eq!(calls.started_one().role, Role::SpecCheck);
    }

    #[tokio::test]
    async fn needs_a_human_when_the_spec_check_spends_the_budget() {
        let world = World::new()
            .with(observed(1, TicketState::SpecCheck))
            .runs([run("spec", Role::SpecCheck, 1, RunEnd::BudgetSpent)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(calls.needs_human(), Some("the ticket's budget is spent"));
    }

    #[tokio::test]
    async fn asks_the_author_its_questions_and_waits_for_them() {
        let questions = vec!["Which currency?".to_owned()];
        let world = World::new()
            .with(observed(1, TicketState::SpecCheck))
            .runs([spec_run(SpecCheckOutcome::NeedsInput {
                questions: questions.clone(),
            })]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::WaitingUser));
        assert_eq!(
            calls.comments,
            [(
                ticket(1),
                comments::question("ada", &questions, &RunId("spec".into()))
            )]
        );
        assert!(calls.events.contains(&EventKind::from(QuestionsPosted {
            ticket: (&ticket(1)).into(),
            run_id: "spec".into(),
            questions,
        })));
    }

    #[tokio::test]
    async fn queues_a_ready_spec_whose_prerequisites_are_met() {
        let world = World::new()
            .with(observed(1, TicketState::SpecCheck))
            .runs([spec_run(SpecCheckOutcome::Ready)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Queued));
    }

    #[tokio::test]
    async fn blocks_a_ready_spec_of_a_milestone_that_is_not_active() {
        let mut issue = observed(1, TicketState::SpecCheck);
        issue.issue.milestone = Some(milestone(2, "1.3.0"));
        let world = World::new()
            .with(issue)
            .runs([spec_run(SpecCheckOutcome::Ready)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Blocked));
    }

    #[tokio::test]
    async fn sends_a_dependency_outside_the_project_to_a_human() {
        let mut issue = observed(1, TicketState::SpecCheck);
        issue.dependencies = vec![Dependency {
            ticket: TicketId {
                repo: RepoRef::new("github", "acme/blog"),
                issue: IssueNumber(4),
            },
            status: DependencyStatus::Open,
            milestone: None,
        }];
        let world = World::new()
            .with(issue)
            .runs([spec_run(SpecCheckOutcome::Ready)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(
            calls.needs_human(),
            Some("the dependency github:acme/blog#4 is outside the project")
        );
        assert_eq!(calls.comments.len(), 1);
    }

    #[tokio::test]
    async fn sends_a_dependency_on_no_configured_forge_to_a_human() {
        let mut issue = observed(1, TicketState::SpecCheck);
        issue.issue.unresolved_depends_on = vec!["https://gitea.example/x/y/issues/1".into()];
        let world = World::new()
            .with(issue)
            .runs([spec_run(SpecCheckOutcome::Ready)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }
}

mod waiting_user {
    use super::*;

    fn asked_by(role: Role) -> Manifest {
        let questions = vec!["Which currency?".into()];
        let outcome = if role == Role::SpecCheck {
            Outcome::SpecCheck(SpecCheckOutcome::NeedsInput { questions })
        } else {
            Outcome::Author(AuthorOutcome::NeedsInput { questions })
        };
        run("asker", role, 1, Some(finished(outcome)))
    }

    fn waiting(replies: Vec<Comment>) -> TicketObservation {
        let mut issue = observed(1, TicketState::WaitingUser);
        let question =
            comments::question("ada", &["Which currency?".into()], &RunId("asker".into()));
        issue.comments = vec![comment(1, account("fournil", Access::Write), 10, &question)];
        issue.comments.extend(replies);
        issue
    }

    #[tokio::test]
    async fn resumes_the_spec_check_with_a_reply_from_the_author() {
        let reply = comment(2, account("ada", Access::Read), 20, "In euros.");
        let world = World::new()
            .with(waiting(vec![reply.clone()]))
            .runs([asked_by(Role::SpecCheck)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::SpecCheck));
        let spec = calls.started_one();
        assert_eq!(spec.role, Role::SpecCheck);
        assert_eq!(spec.resume, Some(SessionId("asker-session".into())));
        assert_eq!(
            spec.input,
            RunInput::FollowUp(Feedback::Answers {
                replies: vec![reply]
            })
        );
        assert!(calls.events.iter().any(|e| matches!(
            e,
            EventKind::ReplyReceived(ReplyReceived { from, .. }) if from == "ada"
        )));
    }

    #[tokio::test]
    async fn resumes_the_author_from_its_base_with_a_reply_from_a_maintainer() {
        let reply = comment(2, account("grace", Access::Triage), 20, "In euros.");
        let world = World::new()
            .with(waiting(vec![reply]))
            .runs([asked_by(Role::Author)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
        assert_eq!(calls.started_one().role, Role::Author);
        assert_eq!(
            calls.started_one().workspace.target.base,
            CommitId("asker-base".into())
        );
    }

    #[tokio::test]
    async fn ignores_a_reply_from_someone_else_and_reminds_the_author() {
        let stranger = comment(2, account("mallory", Access::Read), 20, "In bitcoins.");
        let world = World::new()
            .with(waiting(vec![stranger]))
            .runs([asked_by(Role::Author)]);

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.comments, [(ticket(1), comments::reminder("ada"))]);
    }

    #[tokio::test]
    async fn does_not_remind_before_the_interval() {
        let reminder = comment(
            3,
            account("fournil", Access::Write),
            100,
            &comments::reminder("ada"),
        );
        let world = World::new()
            .with(waiting(vec![reminder]))
            .runs([asked_by(Role::Author)]);

        let calls = world.tick().await;

        assert_eq!(calls.comments, []);
    }

    #[tokio::test]
    async fn closes_an_issue_unanswered_past_the_configured_delay() {
        let mut world = World::new()
            .with(waiting(vec![]))
            .runs([asked_by(Role::Author)]);
        world.config.timing.close_unanswered_after = Some(std::time::Duration::from_hours(1));

        let calls = world.tick().await;

        assert_eq!(calls.closed, [ticket(1)]);
        assert!(calls.events.iter().any(|e| matches!(
            e,
            EventKind::TicketMoved(TicketMoved { from, trigger, to: None, .. })
                if from == "waiting-user" && trigger == "issue_closed"
        )));
    }

    #[tokio::test]
    async fn posts_the_questions_a_crash_left_unposted() {
        let mut issue = waiting(vec![]);
        issue.comments.clear();
        let world = World::new().with(issue).runs([asked_by(Role::Author)]);

        let calls = world.tick().await;

        assert_eq!(
            calls.comments,
            [(
                ticket(1),
                comments::question("ada", &["Which currency?".into()], &RunId("asker".into()))
            )]
        );
    }

    #[tokio::test]
    async fn moves_the_label_a_crash_left_behind_a_resumed_run() {
        let resumed = run("resumed", Role::Author, 30, None);
        let world = World::new()
            .with(waiting(vec![]))
            .runs([asked_by(Role::Author), resumed])
            .alive("resumed");

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
        assert_eq!(calls.started.len(), 0);
    }
}

mod blocked {
    use super::*;

    fn blocked_on(status: DependencyStatus, dependency_milestone: Option<Milestone>) -> World {
        let mut issue = observed(1, TicketState::Blocked);
        issue.dependencies = vec![Dependency {
            ticket: TicketId {
                repo: auth(),
                issue: IssueNumber(3),
            },
            status,
            milestone: dependency_milestone,
        }];
        World::new().with(issue)
    }

    #[tokio::test]
    async fn queues_a_ticket_once_its_dependency_in_another_repository_is_merged() {
        let world = blocked_on(DependencyStatus::Merged, None);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Queued));
    }

    #[tokio::test]
    async fn keeps_a_ticket_blocked_on_a_dependency_closed_without_a_merge() {
        let world = blocked_on(DependencyStatus::Closed, None);

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn sends_a_ticket_whose_dependency_was_not_planned_to_a_human() {
        let world = blocked_on(DependencyStatus::NotPlanned, None);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn reports_a_milestone_that_keeps_a_ticket_blocked_past_the_delay() {
        let mut world = blocked_on(DependencyStatus::Open, Some(milestone(2, "1.3.0")));
        world.config.timing.stuck_after = std::time::Duration::ZERO;

        let calls = world.tick().await;

        assert!(calls.events.iter().any(|e| matches!(
            e,
            EventKind::MilestoneStuck(MilestoneStuck { repository, milestone, .. })
                if repository.repo() == auth() && milestone == "1.3.0"
        )));
    }

    #[tokio::test]
    async fn does_not_report_a_dependency_waiting_in_its_active_milestone() {
        let mut world = blocked_on(DependencyStatus::Open, Some(milestone(1, "1.2.0")));
        world.config.timing.stuck_after = std::time::Duration::ZERO;

        let calls = world.tick().await;

        assert!(
            !calls
                .events
                .iter()
                .any(|e| matches!(e, EventKind::MilestoneStuck(_)))
        );
    }
}

mod queued {
    use super::*;

    #[tokio::test]
    async fn lets_the_author_reach_the_broker_of_a_project_that_has_one() {
        let mut world = World::new().with(observed(1, TicketState::Queued));
        world.config.projects[0].broker = true;

        let calls = world.tick().await;

        assert_eq!(calls.started_one().broker_project.as_deref(), Some("shop"));
    }

    #[tokio::test]
    async fn keeps_the_author_off_the_broker_of_a_project_without_one() {
        let world = World::new().with(observed(1, TicketState::Queued));

        let calls = world.tick().await;

        assert_eq!(calls.started_one().broker_project, None);
    }

    #[tokio::test]
    async fn starts_the_author_from_the_ticket_when_a_slot_is_free() {
        let world = World::new().with(observed(1, TicketState::Queued));

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
        let spec = calls.started_one();
        assert_eq!(spec.role, Role::Author);
        assert_eq!(spec.model.id, Model("opus".into()));
        assert_eq!(spec.budget, Amount::Usd(Usd(10.0)));
        assert!(matches!(spec.input, RunInput::Ticket(_)));
    }

    #[tokio::test]
    async fn waits_while_the_repository_runs_as_many_tickets_as_it_allows() {
        let world = World::new()
            .with(observed(1, TicketState::Running))
            .with(observed(2, TicketState::Queued))
            .runs([run("busy", Role::Author, 1, None)])
            .alive("busy");

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn gives_the_free_slot_to_one_ticket_only() {
        let world = World::new()
            .with(observed(2, TicketState::Queued))
            .with(observed(3, TicketState::Queued));

        let calls = world.tick().await;

        assert_eq!(calls.labels, [(ticket(2), TicketState::Running)]);
    }

    #[tokio::test]
    async fn starts_nothing_once_the_daily_cap_is_spent_and_says_so_once() {
        let mut world = World::new()
            .with(observed(2, TicketState::Queued))
            .with(observed(3, TicketState::Queued))
            .runs([failed_run("today", 1)]);
        world.budget().daily = Some(Amount::Usd(Usd(1.0)));
        world.config.projects[0].repositories[0].concurrency = 2.try_into().unwrap();

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        let reports = calls
            .events
            .iter()
            .filter(|e| {
                matches!(e, EventKind::DailyBudgetExceeded(DailyBudgetExceeded { day, .. }) if day.to_string() == "2026-12-13")
            })
            .count();
        assert_eq!(reports, 1);
    }

    #[tokio::test]
    async fn starts_nothing_once_the_milestone_cap_is_spent() {
        let mut world = World::new()
            .with(observed(2, TicketState::Queued))
            .runs([run("earlier", Role::Author, -600, None)]);
        world.budget().per_milestone = Some(Amount::Usd(Usd(1.0)));

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert!(calls.events.iter().any(|e| matches!(
            e,
            EventKind::MilestoneBudgetExceeded(MilestoneBudgetExceeded { repository, milestone, .. })
                if repository.repo() == shop() && milestone == "1.2.0"
        )));
    }

    #[tokio::test]
    async fn gives_a_run_no_more_than_the_caps_leave() {
        let mut world = World::new().with(observed(2, TicketState::Queued));
        world.budget().daily = Some(Amount::Usd(Usd(4.0)));

        let calls = world.tick().await;

        assert_eq!(calls.started_one().budget, Amount::Usd(Usd(4.0)));
    }

    #[tokio::test]
    async fn starts_nothing_once_the_daily_cap_in_tokens_is_spent() {
        let mut world = World::new()
            .with(observed(2, TicketState::Queued))
            .runs([failed_run("today", 1)]);
        *world.budget() = tokens(5000);
        world.budget().daily = Some(Amount::Tokens(Tokens(1000)));

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
    }
}

mod running {
    use super::*;

    fn running() -> World {
        World::new().with(observed(1, TicketState::Running))
    }

    #[tokio::test]
    async fn waits_for_an_author_still_running() {
        let world = running()
            .runs([run("a1", Role::Author, 1, None)])
            .alive("a1");

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn resumes_the_session_of_a_run_that_died_with_fournil() {
        let world = running().runs([run("a1", Role::Author, 1, None)]);

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.resume, Some(SessionId("a1-session".into())));
        assert_eq!(spec.workspace.target.base, CommitId("a1-base".into()));
        assert!(matches!(
            spec.input,
            RunInput::FollowUp(Feedback::Retry { .. })
        ));
    }

    /// `run`, charged to a workspace that held the repository before the one that holds it now.
    fn made_before_a_move(run: Manifest) -> Manifest {
        Manifest {
            charge: Some(Charge {
                workspace: Uuid::from_u128(0xbe),
                profile: None,
            }),
            ..run
        }
    }

    #[tokio::test]
    async fn starts_a_fresh_session_once_the_repository_moved_to_another_workspace() {
        let world = running().runs([made_before_a_move(run("a1", Role::Author, 1, None))]);

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.resume, None);
        assert!(
            matches!(spec.input, RunInput::Ticket(_)),
            "{:?}",
            spec.input
        );
    }

    #[tokio::test]
    async fn counts_none_of_the_attempts_made_under_the_former_workspace() {
        let world = running().runs([
            made_before_a_move(failed_run("a1", 1)),
            made_before_a_move(failed_run("a2", 10)),
            made_before_a_move(failed_run("a3", 20)),
        ]);

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started_one().resume, None);
    }

    #[tokio::test]
    async fn publishes_what_the_author_is_done_with() {
        let world = running().runs([done_run("a1", 1)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Publishing));
    }

    #[tokio::test]
    async fn retries_a_failure_in_the_same_session_with_an_attempt_left() {
        let world = running().runs([failed_run("a1", 1)]);

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        let spec = calls.started_one();
        assert_eq!(spec.resume, Some(SessionId("a1-session".into())));
        assert_eq!(
            spec.input,
            RunInput::FollowUp(Feedback::Retry {
                reason: "tests fail".into()
            })
        );
        assert_eq!(spec.budget, Amount::Usd(Usd(9.0)));
    }

    #[tokio::test]
    async fn needs_a_human_once_the_attempts_are_spent() {
        let world = running().runs([
            failed_run("a1", 1),
            failed_run("a2", 10),
            failed_run("a3", 20),
        ]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(
            calls.needs_human(),
            Some("the author failed, and no attempt is left")
        );
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn needs_a_human_once_the_budget_is_spent() {
        let mut expensive = failed_run("a1", 1);
        expensive.usage.cost = Some(Usd(10.0));
        let world = running().runs([expensive]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert!(calls.events.iter().any(|e| matches!(
            e,
            EventKind::TicketBudgetExceeded(TicketBudgetExceeded { ticket: exceeded, .. })
                if exceeded.id() == ticket(1)
        )));
    }

    #[tokio::test]
    async fn retries_with_what_is_left_of_a_token_budget() {
        let mut world = running().runs([unpriced(failed_run("a1", 1))]);
        *world.budget() = tokens(5000);

        let calls = world.tick().await;

        assert_eq!(calls.started_one().budget, Amount::Tokens(Tokens(4000)));
    }

    #[tokio::test]
    async fn needs_a_human_once_the_runs_spent_a_token_budget() {
        let mut world = running().runs([
            unpriced(run("spec", Role::SpecCheck, 0, None)),
            unpriced(failed_run("a1", 1)),
        ]);
        *world.budget() = tokens(2000);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(calls.started.len(), 0);
        assert!(calls.events.iter().any(|e| matches!(
            e,
            EventKind::TicketBudgetExceeded(TicketBudgetExceeded { spending, .. })
                if spending.unit == Unit::Tokens && spending.spent == 2000.into()
        )));
    }

    #[tokio::test]
    async fn stops_the_ticket_before_its_next_attempt_once_its_budget_drops_below_its_spend() {
        let mut world = running().runs([failed_run("a1", 1), failed_run("a2", 10)]);
        let mut lowered = world.budget().clone();
        lowered.per_ticket = Amount::Usd(Usd(1.5));

        let calls = world.tick_under(lowered).await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn gives_the_next_attempt_what_a_raised_budget_leaves() {
        let mut world = running().runs([failed_run("a1", 1)]);
        let mut raised = world.budget().clone();
        raised.per_ticket = Amount::Usd(Usd(20.0));

        let calls = world.tick_under(raised).await;

        assert_eq!(calls.started_one().budget, Amount::Usd(Usd(19.0)));
    }

    #[tokio::test]
    async fn counts_in_tokens_what_the_ticket_spent_in_dollars_once_the_budget_counts_tokens() {
        let world = running().runs([failed_run("a1", 1)]);

        let calls = world.tick_under(tokens(5000)).await;

        assert_eq!(calls.started_one().budget, Amount::Tokens(Tokens(4000)));
    }

    #[tokio::test]
    async fn needs_a_human_once_the_budget_counts_dollars_over_runs_with_no_price() {
        let mut world = running().runs([unpriced(failed_run("a1", 1))]);
        *world.budget() = tokens(5000);
        let dollars = World::new().budget().clone();

        let calls = world.tick_under(dollars).await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(
            calls.needs_human(),
            Some(
                "the author failed, and the ticket's budget now counts dollars, and some of \
                 its runs have no price"
            )
        );
        assert!(
            !calls
                .events
                .iter()
                .any(|e| matches!(e, EventKind::TicketBudgetExceeded(_)))
        );
    }

    #[tokio::test]
    async fn needs_a_human_when_a_run_spends_the_budget_before_its_end() {
        let world = running().runs([run("a1", Role::Author, 1, Some(RunEnd::BudgetSpent))]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn needs_a_human_when_the_author_finds_nothing_to_do() {
        let world = running().runs([run(
            "a1",
            Role::Author,
            1,
            authored(AuthorOutcome::NothingToDo {
                reason: "already there".into(),
            }),
        )]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(
            calls.needs_human(),
            Some("the author found nothing to do: already there")
        );
    }

    #[tokio::test]
    async fn runs_ci_again_on_a_flaky_failure() {
        let mut world = running().runs([run(
            "a2",
            Role::Author,
            1,
            authored(AuthorOutcome::Flaky {
                reason: "network".into(),
            }),
        )]);
        world.open_pull_request = Some(pull_request(CiStatus::Red));

        let calls = world.tick().await;

        assert_eq!(calls.reruns.len(), 1);
        assert_eq!(calls.label(), Some(TicketState::Ci));
    }

    #[tokio::test]
    async fn asks_the_authors_questions() {
        let world = running().runs([run(
            "a1",
            Role::Author,
            1,
            authored(AuthorOutcome::NeedsInput {
                questions: vec!["Which currency?".into()],
            }),
        )]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::WaitingUser));
        assert_eq!(calls.comments.len(), 1);
    }

    #[tokio::test]
    async fn starts_an_author_that_a_crash_left_unstarted() {
        let world = running();

        let calls = world.tick().await;

        assert_eq!(calls.started_one().role, Role::Author);
        assert_eq!(calls.started_one().resume, None);
    }
}

mod publishing {
    use super::*;

    #[tokio::test]
    async fn records_every_step_of_a_tick_in_the_chain_its_snapshot_started() {
        let world = World::new()
            .with(observed(1, TicketState::Publishing))
            .runs([done_run("a1", 1)]);
        let started = world.snapshot.cause.clone();

        let calls = world.tick().await;

        let ended_published_moved_and_two_releases = vec![started; 5];
        assert_eq!(calls.chains, ended_published_moved_and_two_releases);
    }

    #[tokio::test]
    async fn opens_the_pull_request_of_the_authors_commits() {
        let world = World::new()
            .with(observed(1, TicketState::Publishing))
            .runs([done_run("a1", 1)]);

        let calls = world.tick().await;

        assert_eq!(calls.published, [RunId("a1".into())]);
        assert_eq!(calls.label(), Some(TicketState::Ci));
    }

    #[tokio::test]
    async fn sends_a_conflict_back_to_the_author_on_its_branch() {
        let mut world = World::new()
            .with(observed(1, TicketState::Publishing))
            .runs([done_run("a1", 1)]);
        world.publication = Publication::Conflict {
            files: vec!["src/cart.rs".into()],
        };

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
        let spec = calls.started_one();
        assert_eq!(spec.workspace.target.checkout, "fournil/1");
        assert_eq!(
            spec.input,
            RunInput::FollowUp(Feedback::RebaseConflict {
                files: vec!["src/cart.rs".into()]
            })
        );
    }
}

mod ci {
    use super::*;

    fn in_ci(pr: PullRequest) -> World {
        World::new()
            .with(with_pull_request(observed(1, TicketState::Ci), pr))
            .runs([done_run("a1", 1)])
    }

    #[tokio::test]
    async fn sends_a_green_or_absent_ci_to_review() {
        for ci in [CiStatus::Green, CiStatus::None] {
            let world = in_ci(pull_request(ci));

            let calls = world.tick().await;

            assert_eq!(calls.label(), Some(TicketState::Review), "{ci:?}");
        }
    }

    #[tokio::test]
    async fn sends_a_red_ci_back_to_the_author_with_its_logs() {
        let failure = CiFailure {
            check: "test".into(),
            log: "assertion failed".into(),
        };
        let mut world = in_ci(pull_request(CiStatus::Red));
        world.ci_failures = vec![failure.clone()];

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
        assert_eq!(
            calls.started_one().input,
            RunInput::FollowUp(Feedback::CiFailed {
                failures: vec![failure]
            })
        );
    }

    #[tokio::test]
    async fn waits_for_a_pending_ci_within_its_timeout() {
        let world = in_ci(pull_request(CiStatus::Pending { since: at(100) }));

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn needs_a_human_when_ci_stays_pending_past_its_timeout() {
        let world = in_ci(pull_request(CiStatus::Pending { since: at(60) }));

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn sends_a_persons_new_change_request_back_to_the_author() {
        let remark = ReviewComment {
            path: Some("src/cart.rs".into()),
            line: Some(3),
            body: "Use a decimal.".into(),
        };
        let mut pr = pull_request(CiStatus::Green);
        pr.change_requests = vec![change_request(30, vec![remark.clone()])];
        let world = in_ci(pr);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
        assert_eq!(
            calls.started_one().input,
            RunInput::FollowUp(Feedback::ChangesRequested {
                comments: vec![remark]
            })
        );
    }

    #[tokio::test]
    async fn ignores_a_change_request_the_last_author_run_already_saw() {
        let mut pr = pull_request(CiStatus::Green);
        pr.change_requests = vec![change_request(0, vec![])];
        let world = in_ci(pr);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Review));
    }

    #[tokio::test]
    async fn closes_the_issue_of_a_merged_pull_request() {
        let mut pr = pull_request(CiStatus::Green);
        pr.state = PullRequestState::Merged;
        let world = in_ci(pr);

        let calls = world.tick().await;

        assert_eq!(calls.closed, [ticket(1)]);
    }
}

mod review {
    use super::*;

    fn in_review() -> World {
        World::new()
            .with(with_pull_request(
                observed(1, TicketState::Review),
                pull_request(CiStatus::Green),
            ))
            .runs([done_run("a1", 1)])
    }

    #[tokio::test]
    async fn starts_a_review_with_what_is_left_of_the_budget() {
        let world = in_review();

        let calls = world.tick().await;

        assert_eq!(calls.reviews.len(), 1);
        let (_, budget, mirrors) = &calls.reviews[0];
        assert_eq!(*budget, Amount::Usd(Usd(9.0)));
        assert_eq!(*mirrors, 1);
    }

    #[tokio::test]
    async fn starts_a_review_with_what_is_left_of_a_token_budget() {
        let mut world = in_review();
        *world.budget() = tokens(5000);

        let calls = world.tick().await;

        let (_, budget, _) = &calls.reviews[0];
        assert_eq!(*budget, Amount::Tokens(Tokens(4000)));
    }

    #[tokio::test]
    async fn merges_an_approved_change_that_passes_every_gate() {
        let world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);

        let calls = world.tick().await;

        assert_eq!(calls.verdicts, [(RunId("r1".into()), Verdict::Approve)]);
        assert_eq!(calls.auto_merged.len(), 1);
        assert_eq!(calls.label(), Some(TicketState::Merging));
    }

    #[tokio::test]
    async fn leaves_an_approved_change_on_a_sensitive_path_for_a_person_to_merge() {
        let mut world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);
        world.changes.files.push(".github/workflows/ci.yaml".into());

        let calls = world.tick().await;

        assert_eq!(calls.auto_merged, []);
        assert_eq!(calls.label(), Some(TicketState::AwaitingMerge));
    }

    #[tokio::test]
    async fn leaves_an_approved_change_for_a_person_without_a_required_check() {
        let mut world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);
        world.required_check = false;

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::AwaitingMerge));
    }

    #[tokio::test]
    async fn sends_the_reviewers_change_request_back_to_the_author() {
        let comments = vec![ReviewComment {
            path: None,
            line: None,
            body: "Missing tests.".into(),
        }];
        let world = in_review().runs([reviewed(
            "r1",
            10,
            Verdict::RequestChanges {
                comments: comments.clone(),
            },
        )]);

        let calls = world.tick().await;

        assert_eq!(calls.verdicts.len(), 1);
        assert_eq!(calls.label(), Some(TicketState::Running));
        assert_eq!(
            calls.started_one().input,
            RunInput::FollowUp(Feedback::ChangesRequested { comments })
        );
    }

    #[tokio::test]
    async fn needs_a_human_when_the_reviewer_asks_for_one() {
        let world = in_review().runs([reviewed(
            "r1",
            10,
            Verdict::NeedsHuman {
                reason: "touches billing".into(),
            },
        )]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn reviews_again_a_change_its_author_touched_since() {
        let world = in_review().runs([reviewed("r1", -30, Verdict::Approve)]);

        let calls = world.tick().await;

        assert_eq!(calls.reviews.len(), 1);
        assert_eq!(calls.labels, []);
    }
}

mod merging {
    use super::*;

    fn merging() -> World {
        World::new()
            .with(with_pull_request(
                observed(1, TicketState::Merging),
                pull_request(CiStatus::Green),
            ))
            .runs([done_run("a1", 1)])
    }

    #[tokio::test]
    async fn waits_for_the_forge_to_merge_an_up_to_date_branch() {
        let world = merging();

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn runs_ci_again_after_a_clean_rebase() {
        let mut world = merging();
        world.update = Update::Rebased;

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Ci));
    }

    #[tokio::test]
    async fn sends_a_rebase_conflict_back_to_the_author() {
        let mut world = merging();
        world.update = Update::Conflict {
            files: vec!["src/cart.rs".into()],
        };

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
    }

    #[tokio::test]
    async fn needs_a_human_when_a_sensitive_path_changes() {
        let mut world = merging();
        world.changes.files.push("mise.toml".into());

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }
}

mod awaiting_merge {
    use super::*;

    fn awaiting(runs: impl IntoIterator<Item = Manifest>) -> World {
        let mut pr = pull_request(CiStatus::Green);
        pr.change_requests = vec![change_request(60, vec![])];
        World::new()
            .with(with_pull_request(
                observed(1, TicketState::AwaitingMerge),
                pr,
            ))
            .runs(runs)
    }

    #[tokio::test]
    async fn sends_a_persons_change_request_back_to_the_author() {
        let world = awaiting([done_run("a1", 1)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
    }

    #[tokio::test]
    async fn needs_a_human_when_a_change_request_finds_no_attempt_left() {
        let world = awaiting([
            failed_run("a1", 1),
            failed_run("a2", 10),
            done_run("a3", 20),
        ]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }
}

mod run_ended {
    use super::*;

    fn running() -> World {
        World::new().with(observed(1, TicketState::Running))
    }

    #[tokio::test]
    async fn reports_how_a_run_no_longer_active_ended_and_what_it_cost() {
        let world = running().runs([failed_run("a1", 1)]);

        let calls = world.tick().await;

        assert_eq!(
            calls.ended(),
            [&RunEnded {
                repository: (&shop()).into(),
                issue: Some(1),
                workspace_id: Some(workspace_id()),
                run_id: "a1".into(),
                role: "author".into(),
                milestone: Some("1.2.0".into()),
                end: "finished".into(),
                outcome: Some("failed".into()),
                cost_usd: Some(1.0),
                tokens: 1000,
                cost_complete: true,
                started_at: at(1),
                ended_at: Some(at(6)),
            }]
        );
    }

    #[tokio::test]
    async fn reports_the_end_before_the_move_it_causes() {
        let world = running().runs([done_run("a1", 1)]);

        let calls = world.tick().await;

        assert!(
            matches!(
                calls.events.as_slice(),
                [EventKind::RunEnded(_), EventKind::TicketMoved(_), ..]
            ),
            "{:?}",
            calls.events
        );
    }

    #[tokio::test]
    async fn reports_nothing_of_a_run_still_alive() {
        let world = running()
            .runs([run("a1", Role::Author, 1, None)])
            .alive("a1");

        let calls = world.tick().await;

        assert!(calls.ended().is_empty(), "{:?}", calls.ended());
    }

    #[tokio::test]
    async fn reports_a_run_that_died_with_an_earlier_fournil_as_interrupted_at_a_partial_cost() {
        let world = running().runs([run("a1", Role::Author, 1, None)]);

        let calls = world.tick().await;

        let ended = calls.ended();
        assert_eq!(ended.len(), 1, "{ended:?}");
        assert_eq!(ended[0].end, "interrupted");
        assert!(!ended[0].cost_complete);
        assert_eq!(ended[0].ended_at, None);
    }

    #[tokio::test]
    async fn reports_a_run_started_before_ready_was_last_set() {
        let world = World::new()
            .with(observed(1, TicketState::SpecCheck))
            .runs([
                run("earlier", Role::Author, -60, RunEnd::Cancelled),
                run("spec", Role::SpecCheck, 1, None),
            ])
            .alive("spec");

        let calls = world.tick().await;

        let runs: Vec<_> = calls.ended().iter().map(|e| e.run_id.as_str()).collect();
        assert_eq!(runs, ["earlier"]);
    }

    #[tokio::test]
    async fn reports_each_end_once_while_it_runs() {
        let world = World::new()
            .with(observed(1, TicketState::NeedsHuman))
            .runs([failed_run("a1", 1)]);

        let calls = world.ticks(2).await;

        assert_eq!(calls.ended().len(), 1);
    }

    #[tokio::test]
    async fn reports_an_end_again_on_the_next_tick_when_the_log_refused_it() {
        let world = World::new()
            .with(observed(1, TicketState::NeedsHuman))
            .runs([failed_run("a1", 1)]);
        let snapshot = world.snapshot.clone();
        let (mut scheduler, _) = world.scheduler();
        let appended = Arc::new(Mutex::new(Vec::new()));
        let mut events = MockEventLog::new();
        let mut refused = false;
        let a = appended.clone();
        events.expect_append().returning(move |event| {
            if !refused {
                refused = true;
                return Box::pin(async {
                    Err(domain::ports::PortError::Transient("disk full".into()))
                });
            }
            a.lock().unwrap().push(event.kind.clone());
            Box::pin(async { Ok(EventId::generate()) })
        });
        scheduler.ports.events = events;

        scheduler.tick(&snapshot).await;
        scheduler.tick(&snapshot).await;

        let appended = appended.lock().unwrap();
        assert!(
            matches!(appended.as_slice(), [EventKind::RunEnded(_)]),
            "{appended:?}"
        );
    }
}

mod cancellation {
    use super::*;

    #[tokio::test]
    async fn cancels_the_run_of_a_ticket_whose_label_was_removed() {
        let world = World::new()
            .runs([run("a1", Role::Author, 1, None)])
            .alive("a1");

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("a1".into())]);
    }

    #[tokio::test]
    async fn reports_the_end_of_the_run_it_cancelled() {
        let world = World::new()
            .runs([run("a1", Role::Author, 1, RunEnd::Cancelled)])
            .alive("a1");

        let calls = world.tick().await;

        let ends: Vec<_> = calls.ended().iter().map(|e| e.end.as_str()).collect();
        assert_eq!(ends, ["cancelled"]);
    }

    #[tokio::test]
    async fn keeps_the_run_of_a_ticket_in_a_repository_it_could_not_read() {
        let mut world = World::new()
            .runs([run("a1", Role::Author, 1, None)])
            .alive("a1");
        world.snapshot.repositories.retain(|r| r.repo != shop());
        world.snapshot.unreachable = vec![shop()];

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, []);
    }
}

mod releases {
    use super::*;

    #[tokio::test]
    async fn advances_the_releases_of_every_repository_read() {
        let world = World::new();

        let calls = world.tick().await;

        assert_eq!(calls.releases, [shop(), auth()]);
    }
}

mod workspaces {
    use super::*;

    fn queued() -> TicketObservation {
        observed(2, TicketState::Queued)
    }

    /// A workspace whose `fast` profile sets the author's model only, with a budget of $3.
    fn with_fast_profile() -> World {
        World::new().profile("fast", &[(Role::Author, "fast-opus")], dollars(3.0))
    }

    fn moved_on(calls: &Calls) -> Vec<&str> {
        calls
            .events
            .iter()
            .filter_map(|e| match e {
                EventKind::TicketMoved(TicketMoved { trigger, .. }) => Some(trigger.as_str()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn runs_a_ticket_with_no_profile_label_with_the_defaults() {
        let world = World::new().with(queued());

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.model.id, Model("opus".into()));
        assert_eq!(spec.budget, Amount::Usd(Usd(10.0)));
        assert_eq!(spec.charge, charge(None));
    }

    #[tokio::test]
    async fn takes_the_role_a_profile_sets_from_it_with_its_budget() {
        let world = with_fast_profile().with(labelled(queued(), &[label("fast", Access::Triage)]));

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.model.id, Model("fast-opus".into()));
        assert_eq!(spec.budget, Amount::Usd(Usd(3.0)));
        assert_eq!(spec.charge, charge(Some("fast")));
    }

    #[tokio::test]
    async fn logs_the_profile_a_run_counts_against_when_it_starts() {
        let world = with_fast_profile().with(labelled(queued(), &[label("fast", Access::Triage)]));

        let calls = world.tick().await;

        let profiles: Vec<_> = calls
            .events
            .iter()
            .filter_map(|e| match e {
                EventKind::RunStarted(started) => Some(started.profile.as_deref()),
                _ => None,
            })
            .collect();
        assert_eq!(profiles, [Some("fast")]);
    }

    #[tokio::test]
    async fn takes_a_role_the_profile_leaves_empty_from_the_defaults() {
        let world = with_fast_profile().with(labelled(
            observed(2, TicketState::SpecCheck),
            &[label("fast", Access::Write)],
        ));

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.model.id, Model("haiku".into()));
        assert_eq!(spec.budget, Amount::Usd(Usd(3.0)));
    }

    #[tokio::test]
    async fn reviews_with_the_profiles_reviewer_and_counts_the_review_against_it() {
        let world = World::new()
            .profile("careful", &[(Role::Reviewer, "opus-max")], dollars(20.0))
            .with(labelled(
                with_pull_request(
                    observed(1, TicketState::Review),
                    pull_request(CiStatus::Green),
                ),
                &[label("careful", Access::Admin)],
            ))
            .runs([done_run("a1", 1)]);

        let calls = world.tick().await;

        assert_eq!(
            calls.reviewed_with,
            [(Model("opus-max".into()), charge(Some("careful")))]
        );
    }

    #[tokio::test]
    async fn sends_a_ticket_with_two_profile_labels_to_a_person() {
        let world = with_fast_profile()
            .profile("cheap", &[], dollars(1.0))
            .with(labelled(
                queued(),
                &[label("fast", Access::Write), label("cheap", Access::Write)],
            ));

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(calls.started.len(), 0);
        assert_eq!(moved_on(&calls), ["profile_labels_conflict"]);
    }

    #[tokio::test]
    async fn sends_a_ticket_labelled_with_an_unknown_profile_to_a_person() {
        let world = World::new().with(labelled(queued(), &[label("turbo", Access::Write)]));

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(moved_on(&calls), ["unknown_profile"]);
        assert_eq!(
            calls.needs_human(),
            Some("the workspace has no profile `turbo`")
        );
    }

    #[tokio::test]
    async fn ignores_a_profile_label_applied_by_someone_without_triage_access() {
        let world = with_fast_profile().with(labelled(
            queued(),
            &[label("fast", Access::Read), label("cheap", Access::Read)],
        ));

        let calls = world.tick().await;

        assert_eq!(calls.started_one().model.id, Model("opus".into()));
    }

    #[tokio::test]
    async fn runs_the_next_attempt_under_a_profile_labelled_since_and_counts_what_was_spent() {
        let world = with_fast_profile()
            .with(labelled(
                observed(1, TicketState::Running),
                &[label("fast", Access::Write)],
            ))
            .runs([failed_run("a1", 1)]);

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.model.id, Model("fast-opus".into()));
        assert_eq!(spec.budget, Amount::Usd(Usd(2.0)));
    }

    #[tokio::test]
    async fn starts_nothing_in_a_workspace_without_default_models_and_sends_nobody_a_ticket() {
        let mut world = World::new().with(queued());
        world.workspace().defaults = None;

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, []);
        assert_eq!(calls.releases, []);
    }

    #[tokio::test]
    async fn starts_no_work_in_a_repository_no_workspace_holds() {
        let mut world = World::new().with(queued());
        world.directory.holders.remove(&shop());

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, []);
        assert_eq!(calls.releases, [auth()]);
    }

    #[tokio::test]
    async fn releases_with_the_defaults_releaser_and_per_release_budget_for_the_workspace() {
        let world = with_fast_profile();

        let calls = world.tick().await;

        let releaser = Some((Model("opus".into()), Amount::Usd(Usd(5.0)), workspace_id()));
        assert_eq!(calls.releasers, [releaser.clone(), releaser]);
    }

    #[tokio::test]
    async fn counts_against_a_profiles_daily_cap_only_the_runs_of_its_tickets() {
        let mut fast = dollars(3.0);
        fast.daily = Some(Amount::Usd(Usd(1.5)));
        let world = World::new()
            .profile("fast", &[], fast)
            .with(labelled(queued(), &[label("fast", Access::Write)]))
            .runs([failed_run("unlabelled", 1)]);

        let calls = world.tick().await;

        assert_eq!(calls.started_one().budget, Amount::Usd(Usd(1.5)));
    }

    #[tokio::test]
    async fn sends_a_ticket_whose_model_cannot_be_opened_to_a_person() {
        let mut world = World::new().with(queued());
        world
            .unavailable
            .insert("opus".into(), Unavailable::NoKeyFile);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(calls.started.len(), 0);
        assert_eq!(moved_on(&calls), ["model_unavailable"]);
    }

    #[tokio::test]
    async fn sends_a_ticket_whose_model_lost_its_price_under_a_dollar_budget_to_a_person() {
        let mut world = World::new().with(queued());
        world.unpriced.push("opus".into());

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(moved_on(&calls), ["model_unpriced"]);
    }
}
