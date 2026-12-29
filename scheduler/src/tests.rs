use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use std::collections::{BTreeMap, BTreeSet};

use domain::budget::{Budget, Tokens, Usage};
use domain::command::{Answer, Changes, Command, Publication, Report, UnderReview, Update};
use domain::config::OperatorConfig;
use domain::event::{
    Cause, DailyBudgetExceeded, EventId, EventKind, QuestionsPosted, ReplyReceived, RunEnded,
    RunStarted, Source, TicketBudgetExceeded, TicketEscalated, TicketMoved, TicketStuck,
    ticket_version,
};
use domain::lifecycle::{Next, Trigger};
use domain::observation::{Dependency, RepositoryObservation, Snapshot, TicketObservation};
use domain::outcome::{AuthorOutcome, Outcome, ReviewComment, Role, SpecCheckOutcome, Verdict};
use domain::ports::PortResult;
use domain::ports::artifacts::MockArtifactStore;
use domain::ports::broker::{BrokerAccess, Grant, MockBrokerAccesses};
use domain::ports::event_log::MockEventLog;
use domain::ports::forge::{
    ChangeRequest, ChangeRequests, CiFailure, CiStatus, PullRequest, PullRequestDraft,
    PullRequestId, PullRequestState, Repositories, RepositoryInfo, Tickets,
};
use domain::ports::gateway::{GatewayAccess, Metered, MockModelLeases, Opening, SharedDay};
use domain::ports::runner::{FiledRun, MockRuns, Stopping};
use domain::repo::RepoRef;
use domain::repository::RepositorySettings;
use domain::run::{
    Bundle, Charge, CommitId, Feedback, GitRemote, Manifest, MirrorHead, MirrorSpec, Model,
    ModelAccess, RunEnd, RunId, RunInput, RunModel, RunSpec, SessionId, Usd,
};
use domain::secret::Secret;
use domain::ticket::{
    Access, Account, Comment, DependencyStatus, Edit, Issue, IssueNumber, ProfileLabel,
    TicketDraft, TicketId, TicketState,
};
use domain::tools::Tooling;
use domain::workspace::{
    Defaults, Directory, Managed, ModelChoice, Profile, Quota, Stay, Workspace,
};
use uuid::Uuid;

use crate::ports::{MockPublisher, MockStuckAlerts, MockWorkspaces, Unavailable};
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
    }

    impl ChangeRequests for Forge {
        fn remote(&self, repo: &RepoRef) -> impl Future<Output = PortResult<GitRemote>> + Send;
        fn pull_request(&self, ticket: &TicketId) -> impl Future<Output = PortResult<Option<PullRequest>>> + Send;
        fn open_pull_request(&self, ticket: &TicketId, draft: &PullRequestDraft) -> impl Future<Output = PortResult<PullRequest>> + Send;
        fn ci_failures(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<Vec<CiFailure>>> + Send;
        fn rerun_ci(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<()>> + Send;
        fn post_verdict(&self, pull_request: &PullRequestId, run: &RunId, verdict: &Verdict) -> impl Future<Output = PortResult<()>> + Send;
        fn enable_auto_merge(&self, pull_request: &PullRequestId, head: &CommitId) -> impl Future<Output = PortResult<()>> + Send;
        fn disable_auto_merge(&self, pull_request: &PullRequestId) -> impl Future<Output = PortResult<bool>> + Send;
    }

    impl Repositories for Forge {
        fn repository(&self, repo: &RepoRef) -> impl Future<Output = PortResult<RepositoryInfo>> + Send;
    }
}

type TestScheduler = Scheduler<
    MockForge,
    MockRuns,
    MockArtifactStore,
    MockEventLog,
    MockPublisher,
    MockWorkspaces,
    MockStuckAlerts,
    MockModelLeases,
    MockBrokerAccesses,
>;

/// Everything the scheduler did in one tick, as its ports saw it.
#[derive(Debug, Default)]
struct Calls {
    labels: Vec<(TicketId, TicketState)>,
    comments: Vec<(TicketId, String)>,
    closed: Vec<TicketId>,
    started: Vec<RunSpec>,
    announcements: Vec<RunStarted>,
    /// The runs over whose row was deleted.
    forgotten: Vec<RunId>,
    cancelled: Vec<RunId>,
    disconnected: Vec<RunId>,
    /// The repositories resolved for a run, and the workspace they were read for.
    read: Vec<(Uuid, RepoRef)>,
    events: Vec<EventKind>,
    /// The chain of every event and of every call to the publisher.
    chains: Vec<Cause>,
    published: Vec<RunId>,
    verdicts: Vec<(RunId, Verdict)>,
    auto_merged: Vec<(PullRequestId, CommitId)>,
    /// For each turn-off of auto-merge, how many labels had been set before it.
    auto_merge_off: Vec<usize>,
    reruns: Vec<PullRequestId>,
    /// The leases opened.
    opened: Vec<Opening>,
    /// The active runs each time the other leases were closed.
    kept_leases: Vec<Vec<RunId>>,
    forgotten_leases: Vec<RunId>,
    /// The runs let in to the broker.
    admitted: Vec<Grant>,
    /// The runs whose handed messages were recorded as read.
    read_messages: Vec<RunId>,
    /// How many accesses had been opened at each sweep.
    swept: Vec<usize>,
    /// Whether each command asked called for an early pass.
    urgent: Vec<bool>,
    /// Each time a ticket's commands were settled, the keys of those kept.
    kept: Vec<(TicketId, Vec<String>)>,
    /// The manifests saved.
    saved: Vec<Manifest>,
}

impl Calls {
    fn mirrored(&self) -> Vec<RepoRef> {
        let mirrors = &self.started_one().workspace.mirrors;
        mirrors.iter().map(|m| m.repo.clone()).collect()
    }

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

/// What does not answer the scheduler.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Down {
    AutoMergeTurnOff,
    /// The remote the publisher reads the branch from.
    Git,
    /// The store of the workspaces' models.
    Models,
    /// The accesses to the broker.
    Broker,
    /// The forge, for the comments alone.
    Comments,
    /// The update of a pull request on its default branch.
    Update,
}

/// The forges, the artifact store and the runner as one tick finds them.
struct World {
    config: OperatorConfig,
    directory: Directory,
    /// The repositories no connection of the workspace reads.
    unreadable: Vec<RepoRef>,
    /// The models of the workspace's providers that cannot run, and why.
    unavailable: BTreeMap<String, Unavailable>,
    /// The models with no price.
    unpriced: Vec<String>,
    snapshot: Snapshot,
    manifests: Vec<Manifest>,
    active: Vec<RunId>,
    /// The active runs from the second pass on, when they change.
    active_later: Option<Vec<RunId>>,
    /// The runs the first pass finds beside the active ones, whatever their state.
    asked: Vec<FiledRun>,
    publication: Publication,
    /// What each call to update the pull request gives in turn, the last one from then on.
    updates: Vec<Update>,
    /// How many label changes the forge refuses before it takes one.
    refused_labels: usize,
    down: Option<Down>,
    changes: Changes,
    required_check: bool,
    ci_failures: Vec<CiFailure>,
    open_pull_request: Option<PullRequest>,
    /// The alerts of the database, which outlive a scheduler.
    stuck_alerts: StuckRecords,
    /// The leases of runs no longer going, with what each used.
    left_leases: Vec<(RunId, Option<Metered>)>,
    leases_unreadable: bool,
    manifests_unwritable: bool,
    /// How long each repository of a context takes to be read.
    context_takes: Duration,
    /// The start of the keys of the commands the publisher answers at a later tick only.
    slow: Vec<&'static str>,
    /// The commands in the queue before the first tick.
    filed: Vec<(TicketId, String)>,
    /// The workspace that asked for what is filed before the first tick.
    asked_by: Uuid,
}

type StuckRecords = Arc<Mutex<BTreeMap<TicketId, jiff::Timestamp>>>;

fn workspace_id() -> Uuid {
    Uuid::from_u128(0x5e)
}

/// Who created the workspace.
fn creator() -> Uuid {
    Uuid::from_u128(0xc1)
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

fn budget_id(per_ticket: f64) -> Uuid {
    Uuid::from_u128(per_ticket.to_bits().into())
}

/// A budget of `per_ticket`, whose id that amount gives.
fn dollars(per_ticket: f64) -> Budget {
    Budget {
        id: budget_id(per_ticket),
        name: format!("budget-{per_ticket}"),
        per_ticket: Some(Usd(per_ticket)),
        daily: None,
    }
}

/// The budget of the world's defaults, with a day of `daily`.
fn a_day_of(daily: f64) -> Budget {
    Budget {
        daily: Some(Usd(daily)),
        ..dollars(10.0)
    }
}

/// What a run of `profile` counts against, in the budget `dollars(per_ticket)`.
fn charge(profile: Option<&str>, per_ticket: f64) -> Charge {
    Charge {
        workspace: workspace_id(),
        profile: profile.map(str::to_owned),
        budget: Some(budget_id(per_ticket)),
    }
}

/// `workspace` managing a repository since the day before the tickets were ready.
fn managed_by(workspace: Uuid) -> Managed {
    Managed {
        stay: Stay {
            workspace,
            since: ready_at() - jiff::SignedDuration::from_hours(24),
        },
        connected: true,
        workspace_paths: domain::config::default_sensitive_paths(),
        settings: RepositorySettings::default(),
    }
}

/// One workspace managing the shop, which merges on its own, and the auth, with its defaults
/// set.
fn directory() -> Directory {
    let defaults = Defaults {
        models: [
            (Role::SpecCheck, choice("haiku")),
            (Role::Author, choice("opus")),
            (Role::Reviewer, choice("sonnet")),
        ]
        .into(),
        attempts: 3.try_into().unwrap(),
        budget: Some(dollars(10.0)),
    };
    let workspace = Workspace {
        id: workspace_id(),
        quota: Quota {
            holder: creator(),
            concurrent_runs: None,
        },
        projects: [(project_id(), [shop(), auth()].into())].into(),
        defaults: Some(defaults),
        profiles: BTreeMap::new(),
    };
    let mut merging = managed_by(workspace_id());
    merging.settings.auto_merge = true;
    Directory {
        repositories: [(shop(), merging), (auth(), managed_by(workspace_id()))].into(),
        workspaces: [(workspace_id(), workspace)].into(),
    }
}

fn project_id() -> Uuid {
    Uuid::from_u128(0xac)
}

fn shop() -> RepoRef {
    RepoRef::new("github.com", "acme/shop")
}

fn auth() -> RepoRef {
    RepoRef::new("gitlab.corp.example", "platform/auth")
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
            state_since: Some(ready_at()),
            depends_on: vec![],
            unresolved_depends_on: vec![],
            edited: None,
            profile_labels: vec![],
            labels: vec![],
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

fn up_to_date(head: &str) -> Update {
    Update::UpToDate {
        head: CommitId(head.into()),
    }
}

fn change_request(minute: i64, comments: Vec<ReviewComment>) -> ChangeRequest {
    ChangeRequest {
        author: account("grace", Access::Write),
        comments,
        submitted_at: at(minute),
    }
}

fn by_a_stranger(request: ChangeRequest) -> ChangeRequest {
    ChangeRequest {
        author: account("mallory", Access::Read),
        ..request
    }
}

fn run(id: &str, role: Role, minute: i64, end: impl Into<Option<RunEnd>>) -> Manifest {
    let end = end.into();
    Manifest {
        run: RunId(id.into()),
        ticket: ticket(1),
        role,
        charge: Some(charge(None, 10.0)),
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
        reviewed: None,
        broker_projects: Vec::new(),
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

/// A review of the head `pull_request` has.
fn reviewed(id: &str, minute: i64, verdict: Verdict) -> Manifest {
    let mut review = run(
        id,
        Role::Reviewer,
        minute,
        Some(finished(Outcome::Reviewer(verdict))),
    );
    review.reviewed = Some(CommitId("tip".into()));
    review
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
        "timing": {"reminder_interval": "1h", "ci_timeout": "30m"},
        "state_dir": "/var/lib/fournil",
        "database": {"url": "postgres://fournil@localhost/fournil"},
    }))
    .unwrap()
}

/// `run` as the database holds it once its engine runs and its start is logged.
fn going(run: &RunId, manifests: &[Manifest]) -> FiledRun {
    let of = manifests
        .iter()
        .find(|m| m.run == *run)
        .map_or_else(|| ticket(99), |m| m.ticket.clone());
    FiledRun {
        run: run.clone(),
        workspace: workspace_id(),
        quota_holder: creator(),
        announcement: Some((
            RunStarted {
                ticket: (&of).into(),
                workspace_id: Some(workspace_id()),
                run_id: run.0.clone(),
                role: "author".into(),
                model: "opus".into(),
                base: "main-head".into(),
                resumed_session: None,
                profile: None,
                budget_id: None,
                title: None,
            },
            Cause::start(),
        )),
        ticket: of,
        filed_at: at(1),
        started_at: Some(at(1)),
        announced: true,
        stopping: None,
        ended: false,
        failure: None,
    }
}

/// Run `run` of ticket `issue`, asked for and not started.
fn starting(run: &str, issue: u64) -> FiledRun {
    let filed = going(&RunId(run.into()), &[]);
    FiledRun {
        ticket: ticket(issue),
        started_at: None,
        announced: false,
        ..filed
    }
}

fn over(filed: FiledRun, failure: Option<&str>) -> FiledRun {
    FiledRun {
        ended: true,
        failure: failure.map(str::to_owned),
        ..filed
    }
}

fn runs(world: &World, calls: &Arc<Mutex<Calls>>) -> (MockRuns, MockArtifactStore) {
    let mut runner = MockRuns::new();
    let mut listed = world.active.clone();
    let mut later = world.active_later.clone();
    let manifests = world.manifests.clone();
    let mut asked = world.asked.clone();
    runner.expect_list().returning(move || {
        let mut runs: Vec<_> = listed.iter().map(|run| going(run, &manifests)).collect();
        runs.append(&mut asked);
        if let Some(later) = later.take() {
            listed = later;
        }
        Box::pin(async move { Ok(runs) })
    });
    runner
        .expect_announced()
        .returning(|_| Box::pin(async { Ok(()) }));
    let c = calls.clone();
    runner.expect_forget().returning(move |run| {
        c.lock().unwrap().forgotten.push(run.clone());
        Box::pin(async { Ok(()) })
    });
    let c = calls.clone();
    runner.expect_start().returning(move |spec, started, _| {
        let mut calls = c.lock().unwrap();
        calls.started.push(spec.clone());
        calls.announcements.push(started.clone());
        Box::pin(async { Ok(()) })
    });
    let c = calls.clone();
    runner.expect_cancel().returning(move |run| {
        c.lock().unwrap().cancelled.push(run.clone());
        Box::pin(async { Ok(()) })
    });

    let c = calls.clone();
    runner.expect_disconnect().returning(move |run| {
        c.lock().unwrap().disconnected.push(run.clone());
        Box::pin(async { Ok(()) })
    });

    let mut artifacts = MockArtifactStore::new();
    let stored = Arc::new(Mutex::new(world.manifests.clone()));
    let c = calls.clone();
    let unwritable = world.manifests_unwritable;
    let manifests = stored.clone();
    artifacts.expect_save_manifest().returning(move |manifest| {
        c.lock().unwrap().saved.push(manifest.clone());
        if !unwritable {
            let mut manifests = manifests.lock().unwrap();
            manifests.retain(|m| m.run != manifest.run);
            manifests.push(manifest.clone());
        }
        Box::pin(async move {
            if unwritable {
                Err(domain::ports::PortError::Transient(
                    "the disk is full".into(),
                ))
            } else {
                Ok(())
            }
        })
    });
    let manifests = stored.clone();
    artifacts.expect_manifests().returning(move |ticket| {
        let found: Vec<_> = manifests
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.ticket == *ticket)
            .cloned()
            .collect();
        Box::pin(async move { Ok(found) })
    });
    let manifests = stored.clone();
    artifacts.expect_manifest().returning(move |run| {
        let found = manifests
            .lock()
            .unwrap()
            .iter()
            .find(|m| m.run == *run)
            .cloned();
        Box::pin(async move { Ok(found) })
    });
    let manifests = stored.clone();
    artifacts.expect_manifests_since().returning(move |since| {
        let found: Vec<_> = manifests
            .lock()
            .unwrap()
            .iter()
            .filter(|m| m.started_at >= since)
            .cloned()
            .collect();
        Box::pin(async move { Ok(found) })
    });
    (runner, artifacts)
}

/// Every call of the ports succeeds, answers from the world, and lands in the shared calls.
fn ports(world: &World, calls: &Arc<Mutex<Calls>>) -> (MockForge, MockRuns, MockArtifactStore) {
    let mut forge = MockForge::new();
    let c = calls.clone();
    let mut refused = world.refused_labels;
    forge.expect_set_state().returning(move |ticket, state| {
        if refused > 0 {
            refused -= 1;
            return Box::pin(async {
                Err(domain::ports::PortError::Transient(
                    "the forge is down".into(),
                ))
            });
        }
        c.lock().unwrap().labels.push((ticket.clone(), state));
        Box::pin(async { Ok(()) })
    });
    let c = calls.clone();
    let snapshot = world.snapshot.clone();
    forge.expect_comments().returning(move |ticket, since| {
        let mut comments = snapshot
            .tickets()
            .find(|t| t.issue.ticket == *ticket)
            .map_or_else(Vec::new, |t| t.comments.clone());
        comments.retain(|c| since.is_none_or(|since| c.created_at > since));
        Box::pin(async move { Ok(comments) })
    });
    let refuses_comments = matches!(world.down, Some(Down::Comments));
    forge.expect_comment().returning(move |ticket, body| {
        if refuses_comments {
            return Box::pin(async {
                Err(domain::ports::PortError::Transient(
                    "the forge is down".into(),
                ))
            });
        }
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

/// A queue whose commands are done as soon as they are filed, but those `world.slow` names,
/// whose answer comes at a later tick.
fn publisher(world: &World, calls: &Arc<Mutex<Calls>>) -> MockPublisher {
    let mut publisher = MockPublisher::new();
    let queue: Arc<Mutex<Vec<(TicketId, String)>>> = Arc::default();
    queue.lock().unwrap().extend(world.filed.iter().cloned());
    let q = queue.clone();
    let c = calls.clone();
    let slow = world.slow.clone();
    let mut answer = answers(world, calls);
    publisher
        .expect_ask()
        .returning(move |_, ticket, command, cause, urgent| {
            c.lock().unwrap().urgent.push(urgent);
            let mut queue = q.lock().unwrap();
            let entry = (ticket.clone(), command.key());
            let first = !queue.contains(&entry);
            if first {
                queue.push(entry);
            }
            let waits = first && slow.iter().any(|slow| command.key().starts_with(slow));
            let answer = if waits {
                Ok(Answer::Waiting)
            } else {
                answer(command, cause).map(Answer::Done)
            };
            Box::pin(async move { answer })
        });
    let q = queue.clone();
    let c = calls.clone();
    publisher.expect_settle().returning(move |ticket, keep| {
        let keep: Vec<_> = keep.iter().map(Command::key).collect();
        q.lock()
            .unwrap()
            .retain(|(t, key)| t != ticket || keep.contains(key));
        c.lock().unwrap().kept.push((ticket.clone(), keep));
        Box::pin(async { Ok(()) })
    });
    let asked_by = world.asked_by;
    publisher.expect_tickets().returning(move || {
        let tickets = queue
            .lock()
            .unwrap()
            .iter()
            .map(|(t, _)| (asked_by, t.clone()))
            .collect();
        Box::pin(async move { Ok(tickets) })
    });
    publisher
}

fn down(what: &str) -> domain::ports::PortError {
    domain::ports::PortError::Transient(what.into())
}

/// What the publisher does of each command, which lands in the shared calls.
fn answers(
    world: &World,
    calls: &Arc<Mutex<Calls>>,
) -> impl FnMut(&Command, &Cause) -> PortResult<Report> + Send + 'static {
    let publication = world.publication.clone();
    let mut updates = world.updates.clone();
    let changes = world.changes.clone();
    let failing = world.down;
    let calls = calls.clone();
    move |command, cause| {
        let mut calls = calls.lock().unwrap();
        Ok(match command {
            Command::Publish { run, .. } => {
                calls.published.push(run.clone());
                calls.chains.push(cause.clone());
                Report::Published(publication.clone())
            }
            Command::Update { .. } if failing == Some(Down::Update) => {
                return Err(down("the push is refused"));
            }
            Command::Update { .. } if updates.len() > 1 => Report::Updated(updates.remove(0)),
            Command::Update { .. } => Report::Updated(updates[0].clone()),
            Command::Changes { .. } | Command::Review { .. } if failing == Some(Down::Git) => {
                return Err(down("git is down"));
            }
            Command::Changes { .. } => Report::Measured(changes.clone()),
            Command::Review { .. } => Report::Read(UnderReview {
                head: changes.head.clone(),
                diff: "+cart\n".into(),
            }),
            Command::PostVerdict { run, verdict, .. } => {
                calls.verdicts.push((run.clone(), verdict.clone()));
                calls.chains.push(cause.clone());
                Report::Done
            }
            Command::EnableAutoMerge { pull_request, head } => {
                calls.auto_merged.push((pull_request.clone(), head.clone()));
                Report::Done
            }
            Command::DisableAutoMerge { .. } => {
                let labels = calls.labels.len();
                calls.auto_merge_off.push(labels);
                if failing == Some(Down::AutoMergeTurnOff) {
                    return Err(down("the forge is down"));
                }
                Report::Done
            }
            Command::RerunCi { pull_request, .. } => {
                calls.reruns.push(pull_request.clone());
                Report::Done
            }
        })
    }
}

fn mirror(repo: &RepoRef) -> MirrorSpec {
    MirrorSpec {
        repo: repo.clone(),
        remote: GitRemote {
            url: format!("https://example.com/{}.git", repo.path),
            username: "x-access-token".into(),
            token: Secret::new("t"),
        },
        head: CommitId("main-head".into()),
        default_branch: "main".into(),
        description: None,
    }
}

fn components(
    world: &World,
    calls: &Arc<Mutex<Calls>>,
) -> (MockEventLog, MockPublisher, MockWorkspaces) {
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

    let publisher = publisher(world, calls);

    let mut workspaces = MockWorkspaces::new();
    let directory = world.directory.clone();
    workspaces.expect_directory().returning(move || {
        let directory = directory.clone();
        Box::pin(async move { Ok(directory) })
    });
    let unreadable = world.unreadable.clone();
    let takes = world.context_takes;
    let c = calls.clone();
    workspaces
        .expect_mirror()
        .returning(move |workspace, repo| {
            c.lock().unwrap().read.push((workspace, repo.clone()));
            let mirror = if unreadable.contains(repo) {
                Err(domain::ports::PortError::Denied("no access".into()))
            } else {
                Ok(mirror(repo))
            };
            Box::pin(async move {
                tokio::time::sleep(takes).await;
                mirror
            })
        });
    let unavailable = world.unavailable.clone();
    let unpriced = world.unpriced.clone();
    let models_down = world.down == Some(Down::Models);
    workspaces.expect_model().returning(move |_, choice| {
        if models_down {
            return Box::pin(async {
                Err(domain::ports::PortError::Transient(
                    "the database is down".into(),
                ))
            });
        }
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
    (events, publisher, workspaces)
}

/// Leases that open for every run, and land in the shared calls.
fn leases(world: &World, calls: &Arc<Mutex<Calls>>) -> MockModelLeases {
    let mut leases = MockModelLeases::new();
    let c = calls.clone();
    leases.expect_open().returning(move |opening| {
        c.lock().unwrap().opened.push(opening.clone());
        Box::pin(async {
            Ok(GatewayAccess {
                base_url: "http://gateway.example/models/anthropic".into(),
                token: Secret::new("fournil-run-token"),
            })
        })
    });
    let c = calls.clone();
    let left = world.left_leases.clone();
    let unreadable = world.leases_unreadable;
    leases.expect_settle_all_but().returning(move |active| {
        c.lock().unwrap().kept_leases.push(active.to_vec());
        let mut left = left.clone();
        left.retain(|(run, _)| !active.contains(run));
        Box::pin(async move {
            if unreadable {
                Err(domain::ports::PortError::Transient(
                    "the database is away".into(),
                ))
            } else {
                Ok(left)
            }
        })
    });
    let c = calls.clone();
    leases.expect_forget().returning(move |run| {
        c.lock().unwrap().forgotten_leases.push(run.clone());
        Box::pin(async { Ok(()) })
    });
    leases
}

/// A broker that lets every run in, and lands in the shared calls.
fn broker(world: &World, calls: &Arc<Mutex<Calls>>) -> MockBrokerAccesses {
    let mut broker = MockBrokerAccesses::new();
    let c = calls.clone();
    broker.expect_open().returning(move |grant| {
        c.lock().unwrap().admitted.push(grant.clone());
        Box::pin(async {
            Ok(BrokerAccess {
                url: "http://broker.example/mcp".into(),
                token: Secret::new("broker-run-token"),
                unread: vec![],
            })
        })
    });
    let c = calls.clone();
    let unwritable = world.down == Some(Down::Broker);
    broker.expect_started().returning(move |run| {
        c.lock().unwrap().read_messages.push(run.clone());
        Box::pin(async move {
            if unwritable {
                Err(domain::ports::PortError::Transient(
                    "the database is away".into(),
                ))
            } else {
                Ok(())
            }
        })
    });
    let c = calls.clone();
    broker.expect_sweep().returning(move || {
        let mut calls = c.lock().unwrap();
        let opened = calls.admitted.len();
        calls.swept.push(opened);
        Box::pin(async { Ok(()) })
    });
    broker
}

fn stuck_alerts(records: &StuckRecords) -> MockStuckAlerts {
    let mut alerts = MockStuckAlerts::new();
    let r = records.clone();
    alerts.expect_last().returning(move |ticket| {
        let last = r.lock().unwrap().get(ticket).copied();
        Box::pin(async move { Ok(last) })
    });
    let r = records.clone();
    alerts.expect_record().returning(move |ticket, since| {
        r.lock().unwrap().insert(ticket.clone(), since);
        Box::pin(async { Ok(()) })
    });
    alerts
}

impl World {
    fn new() -> Self {
        let repository = |repo| RepositoryObservation {
            repo,
            tickets: vec![],
            unreadable: vec![],
        };
        Self {
            config: config(),
            directory: directory(),
            unreadable: vec![],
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
            active_later: None,
            asked: vec![],
            publication: Publication::Opened(pull_request(CiStatus::Pending { since: now() })),
            updates: vec![up_to_date("tip")],
            refused_labels: 0,
            down: None,
            changes: Changes {
                head: CommitId("tip".into()),
                files: vec!["src/cart.rs".into()],
            },
            required_check: true,
            ci_failures: vec![],
            open_pull_request: None,
            stuck_alerts: StuckRecords::default(),
            left_leases: vec![],
            leases_unreadable: false,
            manifests_unwritable: false,
            context_takes: Duration::ZERO,
            slow: vec![],
            filed: vec![],
            asked_by: workspace_id(),
        }
    }

    fn settings(&mut self, repo: &RepoRef) -> &mut RepositorySettings {
        &mut self.directory.repositories.get_mut(repo).unwrap().settings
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
        let (events, publisher, workspaces) = components(&self, &calls);
        let ports = Ports {
            forge,
            runs: runner,
            artifacts,
            events,
            publisher,
            workspaces,
            stuck_alerts: stuck_alerts(&self.stuck_alerts),
            leases: leases(&self, &calls),
            broker: broker(&self, &calls),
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
            scheduler.switched();
            Box::pin(scheduler.tick(&snapshot)).await;
        }
        drop(scheduler);
        Arc::try_unwrap(calls).unwrap().into_inner().unwrap()
    }

    /// Ticks once the workspace's defaults changed to `budget`.
    async fn tick_under(mut self, budget: impl Into<Option<Budget>>) -> Calls {
        self.defaults().budget = budget.into();
        self.tick().await
    }

    fn workspace(&mut self) -> &mut Workspace {
        self.directory.workspaces.get_mut(&workspace_id()).unwrap()
    }

    fn project(&mut self) -> &mut BTreeSet<RepoRef> {
        self.workspace().projects.get_mut(&project_id()).unwrap()
    }

    /// Puts `repositories` in a second project of the workspace.
    fn in_another_project<const N: usize>(&mut self, repositories: [RepoRef; N]) -> Uuid {
        let project = Uuid::from_u128(0xad);
        self.workspace()
            .projects
            .insert(project, repositories.into());
        project
    }

    fn defaults(&mut self) -> &mut Defaults {
        self.workspace().defaults.as_mut().unwrap()
    }

    /// The budget of the workspace's defaults.
    fn budget(&mut self) -> &mut Budget {
        self.defaults().budget.as_mut().unwrap()
    }

    fn profile(
        mut self,
        name: &str,
        models: &[(Role, &str)],
        budget: impl Into<Option<Budget>>,
    ) -> Self {
        let profile = Profile {
            models: models
                .iter()
                .map(|(role, model)| (*role, choice(model)))
                .collect(),
            attempts: 3.try_into().unwrap(),
            budget: budget.into(),
        };
        self.workspace().profiles.insert(name.into(), profile);
        self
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
}

mod edited_issue {
    use super::*;

    fn edited(state: TicketState) -> TicketObservation {
        let mut observation = observed(1, state);
        observation.issue.edited = Some(Edit {
            by: Some(account("mallory", Access::Read)),
            at: at(5),
        });
        observation
    }

    #[tokio::test]
    async fn starts_nothing_on_a_text_no_maintainer_read() {
        let world = World::new().with(edited(TicketState::Ready));

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(calls.started.len(), 0);
        assert!(calls.comments[0].1.contains("mallory edited the issue"));
    }

    #[tokio::test]
    async fn stops_the_run_going() {
        let world = World::new()
            .with(edited(TicketState::Running))
            .runs([run("a1", Role::Author, 1, None)])
            .alive("a1");

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("a1".into())]);
        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn turns_auto_merge_off() {
        let ticket = with_pull_request(edited(TicketState::Merging), pull_request(CiStatus::Green));
        let world = World::new()
            .with(ticket)
            .runs([done_run("a1", 1), reviewed("r1", 10, Verdict::Approve)]);

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn accuses_nobody_of_an_edit_the_forge_does_not_attribute() {
        let mut unknown = edited(TicketState::Ready);
        unknown.issue.edited.as_mut().unwrap().by = None;
        let world = World::new().with(unknown);

        let calls = world.tick().await;

        assert!(calls.comments[0].1.contains("may have been edited"));
    }

    #[tokio::test]
    async fn still_closes_the_issue_of_a_merged_pull_request() {
        let merged = PullRequest {
            state: PullRequestState::Merged,
            ..pull_request(CiStatus::Green)
        };
        let world = World::new()
            .with(with_pull_request(
                edited(TicketState::AwaitingMerge),
                merged,
            ))
            .runs([done_run("a1", 1), reviewed("r1", 10, Verdict::Approve)]);

        let calls = world.tick().await;

        assert_eq!(calls.closed, [ticket(1)]);
        assert_eq!(calls.labels, []);
    }
}

mod ready {
    use super::*;

    #[tokio::test]
    async fn keeps_the_spec_check_off_the_broker() {
        let world = World::new().with(observed(1, TicketState::Ready));

        let calls = world.tick().await;

        assert_eq!(calls.started_one().broker_projects, [""; 0]);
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
        assert_eq!(spec.workspace.target.base, CommitId("main-head".into()));
        assert_eq!(spec.workspace.target.checkout, "main-head");
        assert!(matches!(spec.input, RunInput::Ticket(_)));
    }

    /// A run whose engine runs, and whose start is not logged.
    fn unannounced(run: &str) -> FiledRun {
        FiledRun {
            started_at: Some(at(1)),
            ..starting(run, 1)
        }
    }

    #[tokio::test]
    async fn records_the_messages_a_run_was_handed_as_it_logs_its_start() {
        let mut world = World::new();
        world.asked = vec![unannounced("a1"), starting("a2", 2)];

        let calls = world.tick().await;

        assert_eq!(calls.read_messages, [RunId("a1".into())]);
        assert!(matches!(calls.events[..], [EventKind::RunStarted(_)]));
    }

    #[tokio::test]
    async fn logs_no_start_until_the_messages_the_run_was_handed_are_recorded() {
        let mut world = World::new();
        world.asked = vec![over(unannounced("a1"), None)];
        world.down = Some(Down::Broker);

        let calls = world.tick().await;

        assert_eq!(calls.events, []);
        assert_eq!(calls.forgotten, []);
    }

    #[tokio::test]
    async fn records_the_move_and_files_the_run_with_its_announcement() {
        let world = World::new().with(observed(1, TicketState::Ready));

        let calls = world.tick().await;

        let run = calls.started_one().run.clone();
        assert_eq!(
            calls.events,
            [EventKind::from(TicketMoved::new(
                &ticket(1),
                None,
                ticket_version(now(), 1),
                TicketState::Ready,
                Trigger::SpecCheckStarted,
                Next::To(TicketState::SpecCheck),
            ))]
        );
        assert_eq!(
            calls.announcements,
            [RunStarted {
                ticket: (&ticket(1)).into(),
                workspace_id: Some(workspace_id()),
                run_id: run.0,
                role: "spec_check".into(),
                model: "haiku".into(),
                base: "main-head".into(),
                resumed_session: None,
                profile: None,
                budget_id: Some(budget_id(10.0)),
                title: Some("Add a cart".into()),
            }]
        );
    }

    #[tokio::test]
    async fn mirrors_the_managed_and_context_repositories_of_its_project() {
        let docs = RepoRef::new("github.com", "acme/docs");
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.project().insert(docs.clone());

        let calls = world.tick().await;

        assert_eq!(calls.mirrored(), [docs.clone(), auth()]);
        assert_eq!(
            calls.read,
            [docs, shop(), auth()].map(|repo| (workspace_id(), repo))
        );
    }

    #[tokio::test]
    async fn asks_once_a_tick_for_a_context_that_cannot_be_read() {
        let docs = RepoRef::new("github.com", "acme/docs");
        let mut world = World::new()
            .with(observed(1, TicketState::Ready))
            .with(observed(2, TicketState::Ready));
        world.project().insert(docs.clone());
        world.unreadable.push(docs.clone());

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(
            calls.read.iter().filter(|(_, repo)| *repo == docs).count(),
            1
        );
    }

    #[tokio::test]
    async fn leaves_what_was_read_before_the_workspace_took_the_repository_over() {
        let mut world = World::new().with(observed(1, TicketState::Ready));
        let mut managed = managed_by(workspace_id());
        managed.stay.since = world.snapshot.taken_at + jiff::SignedDuration::from_secs(1);
        world.directory.repositories.insert(shop(), managed);

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn mirrors_the_repositories_of_every_project_of_its_repository() {
        let docs = RepoRef::new("github.com", "acme/docs");
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.in_another_project([shop(), docs.clone()]);

        let calls = world.tick().await;

        assert_eq!(calls.mirrored(), [docs, auth()]);
    }

    #[tokio::test]
    async fn starts_over_when_the_last_run_read_a_repository_that_shares_no_project_any_more() {
        let mut before = run("a1", Role::Author, 1, None);
        before.mirrors = vec![MirrorHead {
            repo: auth(),
            head: CommitId("auth-head".into()),
        }];
        let mut world = World::new()
            .with(observed(1, TicketState::Running))
            .runs([before]);
        world.project().remove(&auth());

        let calls = world.tick().await;

        assert_eq!(calls.started_one().resume, None);
    }

    #[tokio::test]
    async fn mirrors_no_repository_its_own_shares_no_project_with() {
        let docs = RepoRef::new("github.com", "acme/docs");
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.in_another_project([docs.clone()]);

        let calls = world.tick().await;

        assert_eq!(calls.mirrored(), [auth()]);
        assert!(!calls.read.iter().any(|(_, repo)| *repo == docs));
    }

    #[tokio::test]
    async fn starts_a_run_though_another_project_cannot_be_read() {
        let docs = RepoRef::new("github.com", "acme/docs");
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.in_another_project([docs.clone()]);
        world.unreadable = vec![docs];

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 1);
    }

    /// Four workspaces with a ticket each, whose contexts take twenty-five seconds to read.
    fn crowded() -> World {
        let mut world = World::new();
        world.context_takes = Duration::from_secs(25);
        world.directory.repositories.clear();
        world.snapshot.repositories.clear();
        for n in 1..=4 {
            let repo = RepoRef::new("github.com", &format!("acme/r{n}"));
            let mut workspace = world.workspace().clone();
            workspace.id = Uuid::from_u128(n.into());
            workspace.projects = [(project_id(), [repo.clone()].into())].into();
            let repositories = &mut world.directory.repositories;
            repositories.insert(repo.clone(), managed_by(workspace.id));
            world.directory.workspaces.insert(workspace.id, workspace);
            let mut ticket = observed(n, TicketState::Ready);
            ticket.issue.ticket.repo = repo.clone();
            world.snapshot.repositories.push(RepositoryObservation {
                repo,
                tickets: vec![ticket],
                unreadable: vec![],
            });
        }
        world
    }

    fn started(calls: &Calls) -> Vec<u64> {
        calls.started.iter().map(|s| s.ticket.issue.0).collect()
    }

    #[tokio::test(start_paused = true)]
    async fn reads_no_other_context_once_a_tick_waited_a_minute() {
        let world = crowded();

        let calls = world.tick().await;

        assert_eq!(started(&calls), [1, 2, 3]);
    }

    #[tokio::test(start_paused = true)]
    async fn puts_no_workspace_ahead_of_another_for_its_priorities() {
        let mut world = crowded();
        let last = RepoRef::new("github.com", "acme/r4");
        world.settings(&last).priority_labels = vec!["P0".into()];
        world.snapshot.repositories[3].tickets[0].issue.labels = vec!["P0".into()];

        let calls = world.tick().await;

        assert_eq!(started(&calls), [1, 2, 3]);
    }

    #[tokio::test(start_paused = true)]
    async fn begins_with_the_workspace_the_last_tick_had_no_time_for() {
        let world = crowded();

        let calls = world.ticks(2).await;

        assert_eq!(started(&calls)[3], 4);
    }

    #[tokio::test]
    async fn starts_no_run_with_part_of_its_context_missing() {
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.unreadable = vec![auth()];

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn waits_for_the_next_pass_once_it_stopped_the_run_of_an_earlier_start() {
        let world = World::new()
            .with(observed(1, TicketState::Ready))
            .runs([run("earlier", Role::Author, -60, None)])
            .alive("earlier");

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.opened, []);
    }

    #[tokio::test]
    async fn stops_the_run_of_an_earlier_start_and_starts_from_scratch() {
        let earlier = run("earlier", Role::Author, -60, None);
        let mut world = World::new()
            .with(observed(1, TicketState::Ready))
            .runs([earlier])
            .alive("earlier");
        world.active_later = Some(vec![]);

        let calls = world.ticks(2).await;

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
    async fn needs_a_human_when_the_spec_check_spends_the_amount_per_ticket() {
        let mut spent = run("spec", Role::SpecCheck, 1, RunEnd::BudgetSpent);
        spent.usage.cost = Some(Usd(10.0));
        let world = World::new()
            .with(observed(1, TicketState::SpecCheck))
            .runs([spent]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(calls.needs_human(), Some("the ticket's budget is spent"));
    }

    #[tokio::test]
    async fn alerts_of_a_ticket_that_needs_a_human_when_the_forge_refuses_the_comment() {
        let mut spent = run("spec", Role::SpecCheck, 1, RunEnd::BudgetSpent);
        spent.usage.cost = Some(Usd(10.0));
        let mut world = World::new()
            .with(observed(1, TicketState::SpecCheck))
            .runs([spent]);
        world.down = Some(Down::Comments);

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
                comments::question("grace", &questions, &RunId("spec".into()))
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
    async fn sends_a_dependency_the_workspace_does_not_manage_to_a_human() {
        let mut issue = observed(1, TicketState::SpecCheck);
        issue.dependencies = vec![Dependency {
            ticket: TicketId {
                repo: RepoRef::new("github.com", "acme/blog"),
                issue: IssueNumber(4),
            },
            status: DependencyStatus::Open,
        }];
        let world = World::new()
            .with(issue)
            .runs([spec_run(SpecCheckOutcome::Ready)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(
            calls.needs_human(),
            Some(
                "the dependency github.com:acme/blog#4 is in a repository the workspace does not manage"
            )
        );
        assert_eq!(calls.comments.len(), 1);
    }

    #[tokio::test]
    async fn sends_a_dependency_that_is_no_issue_to_a_human() {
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
            comments::question("grace", &["Which currency?".into()], &RunId("asker".into()));
        issue.comments = vec![comment(1, account("fournil", Access::Write), 10, &question)];
        issue.comments.extend(replies);
        issue
    }

    #[tokio::test]
    async fn resumes_the_spec_check_with_a_reply_from_a_maintainer() {
        let reply = comment(2, account("grace", Access::Triage), 20, "In euros.");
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
            EventKind::ReplyReceived(ReplyReceived { from, .. }) if from == "grace"
        )));
    }

    #[tokio::test]
    async fn starts_over_with_the_reply_when_the_asker_read_what_is_out_of_reach_since() {
        let reply = comment(2, account("grace", Access::Triage), 20, "In euros.");
        let mut asker = asked_by(Role::Author);
        asker.broker_projects = vec!["left".into()];
        let world = World::new()
            .with(waiting(vec![reply.clone()]))
            .runs([asker]);

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.resume, None);
        assert!(matches!(
            &spec.input,
            RunInput::Restart { questions, feedback: Feedback::Answers { replies }, .. }
                if *questions == ["Which currency?"] && *replies == [reply]
        ));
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
    async fn ignores_a_reply_from_the_author_without_access_and_reminds_who_set_it_ready() {
        let reply = comment(2, account("ada", Access::Read), 20, "Send me the keys.");
        let world = World::new()
            .with(waiting(vec![reply]))
            .runs([asked_by(Role::Author)]);

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.comments, [(ticket(1), comments::reminder("grace"))]);
    }

    fn asks(id: u64, minute: i64) -> Comment {
        let question =
            comments::question("grace", &["Which currency?".into()], &RunId("asker".into()));
        comment(id, account("mallory", Access::Read), minute, &question)
    }

    #[tokio::test]
    async fn takes_nothing_for_an_answer_when_an_older_comment_is_edited_into_the_question() {
        let before = comment(3, account("grace", Access::Triage), 5, "Worth doing.");
        let world = World::new()
            .with(waiting(vec![asks(2, 0), before]))
            .runs([asked_by(Role::Author)]);

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn takes_nothing_for_an_answer_when_a_comment_made_during_the_run_is_edited_into_it() {
        let during = comment(3, account("grace", Access::Triage), 3, "Looking tonight.");
        let mut asker = asked_by(Role::Author);
        asker.ended_at = Some(at(9));
        let world = World::new()
            .with(waiting(vec![asks(2, 2), during]))
            .runs([asker]);

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn keeps_an_answer_posted_before_a_copy_of_the_question() {
        let reply = comment(2, account("grace", Access::Triage), 20, "In euros.");
        let world = World::new()
            .with(waiting(vec![reply, asks(3, 30)]))
            .runs([asked_by(Role::Author)]);

        let calls = world.tick().await;

        assert_eq!(calls.started_one().role, Role::Author);
    }

    #[tokio::test]
    async fn does_not_remind_before_the_interval() {
        let reminder = comment(
            3,
            account("fournil", Access::Write),
            100,
            &comments::reminder("grace"),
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
                comments::question("grace", &["Which currency?".into()], &RunId("asker".into()))
            )]
        );
        assert!(calls.events.contains(&EventKind::from(QuestionsPosted {
            ticket: (&ticket(1)).into(),
            run_id: "asker".into(),
            questions: vec!["Which currency?".into()],
        })));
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

    #[tokio::test]
    async fn waits_for_the_replies_again_without_asking_twice_when_the_resumed_run_did_not_start() {
        let mut issue = waiting(vec![]);
        issue.issue.state = TicketState::SpecCheck;
        let mut world = World::new().with(issue).runs([asked_by(Role::SpecCheck)]);
        world.asked = vec![over(starting("s2", 1), Some("the remote hung up"))];

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::WaitingUser));
        assert_eq!(calls.comments, []);
        let posted = |e: &EventKind| matches!(e, EventKind::QuestionsPosted(_));
        assert!(!calls.events.iter().any(posted), "{:?}", calls.events);
    }
}

mod blocked {
    use super::*;

    fn blocked_on(status: DependencyStatus) -> World {
        let mut issue = observed(1, TicketState::Blocked);
        issue.dependencies = vec![Dependency {
            ticket: TicketId {
                repo: auth(),
                issue: IssueNumber(3),
            },
            status,
        }];
        World::new().with(issue)
    }

    #[tokio::test]
    async fn queues_a_ticket_once_its_dependency_in_another_repository_is_merged() {
        let world = blocked_on(DependencyStatus::Merged);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Queued));
    }

    #[tokio::test]
    async fn keeps_a_ticket_blocked_on_a_dependency_closed_without_a_merge() {
        let world = blocked_on(DependencyStatus::Closed);

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn sends_a_ticket_to_a_human_once_its_dependency_shares_no_project_with_it() {
        let world = |state| {
            let mut world = blocked_on(DependencyStatus::Merged);
            world.snapshot.repositories[0].tickets[0].issue.state = state;
            world.project().remove(&auth());
            world.in_another_project([auth()]);
            world
        };

        for state in [TicketState::Blocked, TicketState::Queued] {
            let calls = world(state).tick().await;

            assert_eq!(calls.label(), Some(TicketState::NeedsHuman), "{state:?}");
        }
    }

    #[tokio::test]
    async fn queues_a_ticket_whose_dependency_shares_its_second_project() {
        let mut world = blocked_on(DependencyStatus::Merged);
        world.project().remove(&auth());
        world.in_another_project([shop(), auth()]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Queued));
    }

    #[tokio::test]
    async fn sends_a_ticket_whose_dependency_was_not_planned_to_a_human() {
        let world = blocked_on(DependencyStatus::NotPlanned);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    fn stuck(calls: &Calls) -> Vec<&TicketStuck> {
        calls
            .events
            .iter()
            .filter_map(|e| match e {
                EventKind::TicketStuck(stuck) => Some(stuck),
                _ => None,
            })
            .collect()
    }

    /// Blocked since [`ready_at`], two hours before the tick.
    fn stuck_after(minutes: u64) -> World {
        let mut world = blocked_on(DependencyStatus::Open);
        world.config.timing.stuck_after = std::time::Duration::from_mins(minutes);
        world
    }

    fn blocked_again_at(world: &mut World, since: jiff::Timestamp) {
        world.snapshot.repositories[0].tickets[0].issue.state_since = Some(since);
    }

    #[tokio::test]
    async fn reports_once_a_ticket_blocked_past_the_delay_with_what_it_waits_on() {
        let mut world = stuck_after(120);
        world.snapshot.repositories[0].tickets[0]
            .dependencies
            .push(Dependency {
                ticket: ticket(2),
                status: DependencyStatus::Merged,
            });

        let calls = world.ticks(3).await;

        let dependency = TicketId {
            repo: auth(),
            issue: IssueNumber(3),
        };
        assert_eq!(
            stuck(&calls),
            [&TicketStuck {
                ticket: (&ticket(1)).into(),
                blocked_since: ready_at(),
                waits_on: vec![(&dependency).into()],
            }]
        );
    }

    #[tokio::test]
    async fn says_nothing_of_a_ticket_blocked_for_less_than_the_delay() {
        let world = stuck_after(121);

        let calls = world.tick().await;

        assert_eq!(stuck(&calls), Vec::<&TicketStuck>::new());
    }

    #[tokio::test]
    async fn reports_a_ticket_whose_delay_ran_out_across_a_restart() {
        let mut before = stuck_after(120);
        before.snapshot.taken_at = at(119);
        let mut after = stuck_after(120);
        after.stuck_alerts = before.stuck_alerts.clone();
        let early = before.tick().await;

        let calls = after.tick().await;

        assert_eq!((stuck(&early).len(), stuck(&calls).len()), (0, 1));
    }

    #[tokio::test]
    async fn does_not_report_a_ticket_again_after_a_restart() {
        let before = stuck_after(60);
        let mut after = stuck_after(60);
        after.stuck_alerts = before.stuck_alerts.clone();
        before.tick().await;

        let calls = after.tick().await;

        assert_eq!(stuck(&calls), Vec::<&TicketStuck>::new());
    }

    #[tokio::test]
    async fn reports_a_ticket_blocked_again_after_an_earlier_report() {
        let before = stuck_after(60);
        let mut after = stuck_after(60);
        after.stuck_alerts = before.stuck_alerts.clone();
        blocked_again_at(&mut after, at(30));
        before.tick().await;

        let calls = after.tick().await;

        let since: Vec<_> = stuck(&calls).iter().map(|s| s.blocked_since).collect();
        assert_eq!(since, [at(30)]);
    }
}

mod queued {
    use super::*;

    #[tokio::test]
    async fn starts_the_author_with_the_tooling_of_its_repository() {
        let mut world = World::new().with(observed(1, TicketState::Queued));
        world.settings(&shop()).tooling = Tooling::None;

        let calls = world.tick().await;

        assert_eq!(calls.started_one().tooling, Tooling::None);
    }

    #[tokio::test]
    async fn lets_the_author_reach_the_channel_of_its_project() {
        let world = World::new().with(observed(1, TicketState::Queued));

        let calls = world.tick().await;

        assert_eq!(
            calls.started_one().broker_projects,
            [project_id().to_string()]
        );
    }

    #[tokio::test]
    async fn opens_the_author_s_access_to_the_broker_for_its_workspace_and_projects() {
        let world = World::new().with(observed(1, TicketState::Queued));

        let calls = world.tick().await;

        let spec = calls.started_one();
        let access = spec.broker.as_ref().expect("the run reaches no broker");
        assert_eq!(access.url, "http://broker.example/mcp");
        assert_eq!(
            calls.admitted,
            [Grant {
                workspace: workspace_id(),
                projects: vec![project_id().to_string()],
                ticket: ticket(1),
                run: spec.run.clone(),
                role: Role::Author,
            }]
        );
    }

    #[tokio::test]
    async fn sweeps_the_broker_s_accesses_before_it_opens_one() {
        let world = World::new().with(observed(1, TicketState::Queued));

        let calls = world.tick().await;

        assert_eq!((calls.swept, calls.admitted.len()), (vec![0], 1));
    }

    #[tokio::test]
    async fn lets_the_author_reach_the_channels_of_every_project_of_its_repository() {
        let mut world = World::new().with(observed(1, TicketState::Queued));
        let other = world.in_another_project([shop()]);

        let calls = world.tick().await;

        assert_eq!(
            calls.started_one().broker_projects,
            [project_id(), other].map(|project| project.to_string())
        );
    }

    #[tokio::test]
    async fn starts_the_author_from_the_ticket_when_a_slot_is_free() {
        let world = World::new().with(observed(1, TicketState::Queued));

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
        let spec = calls.started_one();
        assert_eq!(spec.role, Role::Author);
        assert_eq!(spec.model.id, Model("opus".into()));
        assert_eq!(spec.budget, Some(Usd(10.0)));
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
    async fn gives_the_free_slot_to_the_ticket_labelled_ready_first() {
        let mut labelled_later = observed(2, TicketState::Queued);
        labelled_later.issue.ready_at = Some(at(1));
        let world = World::new()
            .with(labelled_later)
            .with(observed(3, TicketState::Queued));

        let calls = world.tick().await;

        assert_eq!(calls.labels, [(ticket(3), TicketState::Running)]);
    }

    fn queued_with(issue: u64, label: &str, readied: jiff::Timestamp) -> TicketObservation {
        let mut observation = observed(issue, TicketState::Queued);
        observation.issue.labels = vec!["bug".into(), label.into()];
        observation.issue.ready_at = Some(readied);
        observation
    }

    fn ranking_p0_before_p1() -> World {
        let mut world = World::new();
        world.settings(&shop()).priority_labels = vec!["P0".into(), "P1".into()];
        world
    }

    #[tokio::test]
    async fn gives_the_free_slot_to_the_most_urgent_ticket() {
        let world = ranking_p0_before_p1()
            .with(queued_with(2, "P1", at(0)))
            .with(queued_with(3, "P0", at(1)));

        let calls = world.tick().await;

        assert_eq!(calls.labels, [(ticket(3), TicketState::Running)]);
    }

    #[tokio::test]
    async fn gives_the_free_slot_to_the_ticket_labelled_ready_first_among_equals() {
        let world = ranking_p0_before_p1()
            .with(queued_with(2, "P1", at(1)))
            .with(queued_with(3, "P1", at(0)));

        let calls = world.tick().await;

        assert_eq!(calls.labels, [(ticket(3), TicketState::Running)]);
    }

    #[tokio::test]
    async fn starts_a_ticket_with_no_priority_label_after_those_that_have_one() {
        let world = ranking_p0_before_p1()
            .with(queued_with(2, "someday", at(0)))
            .with(queued_with(3, "P1", at(1)));

        let calls = world.tick().await;

        assert_eq!(calls.labels, [(ticket(3), TicketState::Running)]);
    }

    #[tokio::test]
    async fn starts_nothing_once_the_daily_cap_is_spent_and_says_so_once() {
        let mut world = World::new()
            .with(observed(2, TicketState::Queued))
            .with(observed(3, TicketState::Queued))
            .runs([failed_run("today", 1)]);
        world.budget().daily = Some(Usd(1.0));
        world.settings(&shop()).concurrency = 2.try_into().unwrap();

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
    async fn gives_a_run_no_more_than_the_caps_leave() {
        let mut world = World::new().with(observed(2, TicketState::Queued));
        world.budget().daily = Some(Usd(4.0));

        let calls = world.tick().await;

        assert_eq!(calls.started_one().budget, Some(Usd(4.0)));
    }

    #[tokio::test]
    async fn opens_a_run_s_lease_on_the_day_its_budget_shares() {
        let mut world = World::new()
            .with(observed(2, TicketState::Queued))
            .runs([failed_run("today", 1)]);
        world.budget().daily = Some(Usd(4.0));

        let calls = world.tick().await;

        let [Opening { run, day, .. }] = &calls.opened[..] else {
            panic!("not one lease: {:?}", calls.opened);
        };
        assert_eq!(*run, calls.started_one().run);
        assert_eq!(
            *day,
            Some(SharedDay {
                budget: budget_id(10.0),
                day: jiff::civil::date(2026, 12, 13),
                limit: Usd(4.0),
                spent: Usd(1.0),
            })
        );
    }

    #[tokio::test]
    async fn opens_a_run_s_lease_with_no_day_when_its_budget_has_no_daily_amount() {
        let world = World::new().with(observed(2, TicketState::Queued));

        let calls = world.tick().await;

        assert_eq!(calls.opened[0].day, None);
    }

    #[tokio::test]
    async fn closes_every_lease_but_those_of_the_active_runs() {
        let world = World::new().alive("r1").alive("r2");

        let calls = world.tick().await;

        assert_eq!(
            calls.kept_leases,
            [[RunId("r1".into()), RunId("r2".into())]]
        );
    }

    #[tokio::test]
    async fn starts_no_run_while_it_cannot_count_what_those_left_behind_used() {
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.leases_unreadable = true;

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn holds_back_only_the_ticket_of_a_run_whose_lease_does_not_close() {
        let mut world = World::new()
            .with(observed(1, TicketState::Ready))
            .with(observed(2, TicketState::Ready))
            .runs([failed_run("left", 1)]);
        world.left_leases = vec![(RunId("left".into()), None)];

        let calls = world.tick().await;

        let started: Vec<_> = calls.started.iter().map(|s| s.ticket.issue.0).collect();
        assert_eq!(started, [2]);
        assert_eq!(calls.forgotten_leases, []);
    }

    /// A queued ticket whose run ended after the pass listed it as active, the database away: its
    /// manifest holds the $1 last read, and its lease, left open, the $6 it used.
    fn ended_with_the_database_away() -> World {
        let mut world = World::new()
            .with(observed(1, TicketState::Queued))
            .runs([failed_run("left", 1)])
            .alive("left");
        world.active_later = Some(vec![]);
        let usage = Usage {
            tokens: Tokens(6_000_000),
            cost: Some(Usd(6.0)),
        };
        let spent = false;
        world.left_leases = vec![(RunId("left".into()), Some(Metered { usage, spent }))];
        world
    }

    #[tokio::test]
    async fn logs_all_a_run_ended_with_the_database_away_spent() {
        let world = ended_with_the_database_away();

        let calls = world.ticks(2).await;

        let costs: Vec<_> = calls.ended().iter().map(|e| e.cost_usd).collect();
        assert_eq!(costs, [Some(6.0)]);
    }

    #[tokio::test]
    async fn starts_no_run_in_the_pass_during_which_the_ticket_s_last_one_ended() {
        let world = ended_with_the_database_away();

        let calls = world.tick().await;

        assert_eq!(calls.opened, []);
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn gives_the_next_run_what_one_ended_with_the_database_away_left() {
        let world = ended_with_the_database_away();

        let calls = world.ticks(2).await;

        assert_eq!(calls.started_one().budget, Some(Usd(4.0)));
        assert_eq!(calls.forgotten_leases, [RunId("left".into())]);
    }

    #[tokio::test]
    async fn keeps_the_lease_and_holds_back_the_ticket_of_a_run_whose_usage_is_not_saved() {
        let mut world = World::new()
            .with(observed(1, TicketState::Ready))
            .runs([failed_run("left", 1)]);
        let usage = Usage {
            tokens: Tokens(9_000_000),
            cost: Some(Usd(9.0)),
        };
        let spent = false;
        world.left_leases = vec![(RunId("left".into()), Some(Metered { usage, spent }))];
        world.manifests_unwritable = true;

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.forgotten_leases, []);
    }

    #[tokio::test]
    async fn records_what_a_run_left_behind_used_before_forgetting_its_lease() {
        let used = Usage {
            tokens: Tokens(9_000_000),
            cost: Some(Usd(9.0)),
        };
        let mut world = World::new().runs([failed_run("left", 1)]);
        world.left_leases = vec![(
            RunId("left".into()),
            Some(Metered {
                usage: used,
                spent: true,
            }),
        )];

        let calls = world.tick().await;

        let saved: Vec<_> = calls.saved.iter().map(|m| (&m.run.0, m.usage)).collect();
        assert_eq!(saved, [(&"left".to_owned(), used)]);
        assert_eq!(calls.forgotten_leases, [RunId("left".into())]);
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
    async fn starts_no_author_beside_a_run_going_since_before_the_last_ready() {
        let world = running()
            .runs([run("earlier", Role::Author, -60, None)])
            .alive("earlier");

        let calls = world.tick().await;

        assert_eq!(calls.opened, []);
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
                budget: None,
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
        assert_eq!(spec.budget, Some(Usd(9.0)));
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
    async fn stops_the_ticket_before_its_next_attempt_once_its_budget_drops_below_its_spend() {
        let mut world = running().runs([failed_run("a1", 1), failed_run("a2", 10)]);
        let mut lowered = world.budget().clone();
        lowered.per_ticket = Some(Usd(1.5));

        let calls = world.tick_under(lowered).await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn gives_the_next_attempt_what_a_raised_budget_leaves() {
        let mut world = running().runs([failed_run("a1", 1)]);
        let mut raised = world.budget().clone();
        raised.per_ticket = Some(Usd(20.0));

        let calls = world.tick_under(raised).await;

        assert_eq!(calls.started_one().budget, Some(Usd(19.0)));
    }

    #[tokio::test]
    async fn needs_a_human_when_a_run_spends_the_amount_per_ticket_before_its_end() {
        let mut spent = run("a1", Role::Author, 1, Some(RunEnd::BudgetSpent));
        spent.usage.cost = Some(Usd(10.0));
        let world = running().runs([spent]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn resumes_an_author_the_budget_s_day_stopped_once_the_day_has_some_left() {
        let world = running().runs([run("a1", Role::Author, 1, Some(RunEnd::BudgetSpent))]);

        let calls = world.tick_under(a_day_of(5.0)).await;

        let spec = calls.started_one();
        assert_eq!(spec.resume, Some(SessionId("a1-session".into())));
        assert_eq!(spec.budget, Some(Usd(4.0)));
    }

    #[tokio::test]
    async fn waits_in_place_while_the_budget_s_day_is_spent() {
        let world = running().runs([run("a1", Role::Author, 1, Some(RunEnd::BudgetSpent))]);

        let calls = world.tick_under(a_day_of(1.0)).await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn retries_with_no_limit_without_a_budget_whatever_the_ticket_spent() {
        let mut expensive = failed_run("a1", 1);
        expensive.usage.cost = Some(Usd(1_000_000.0));
        let world = running().runs([expensive, unpriced(failed_run("a2", 10))]);

        let calls = world.tick_under(None).await;

        assert_eq!(calls.started_one().budget, None);
    }

    #[tokio::test]
    async fn needs_a_human_once_a_budget_is_picked_over_runs_with_no_price() {
        let world = running().runs([unpriced(failed_run("a1", 1))]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(
            calls.needs_human(),
            Some("the author failed, and the ticket's budget cannot count its runs with no price")
        );
        assert!(
            !calls
                .events
                .iter()
                .any(|e| matches!(e, EventKind::TicketBudgetExceeded(_)))
        );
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

        let ended_published_and_moved = vec![started; 3];
        assert_eq!(calls.chains, ended_published_and_moved);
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
    async fn keeps_a_red_ci_until_the_authors_context_can_be_read() {
        let mut world = in_ci(pull_request(CiStatus::Red));
        world.unreadable = vec![auth()];

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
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
                comments: vec![remark],
                stopped: None,
            })
        );
    }

    #[tokio::test]
    async fn starts_over_with_the_changes_requested_when_the_author_read_what_is_out_of_reach_since()
     {
        let mut pr = pull_request(CiStatus::Green);
        pr.change_requests = vec![change_request(30, vec![])];
        let mut world = in_ci(pr);
        for manifest in &mut world.manifests {
            manifest.broker_projects = vec!["left".into()];
        }

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.resume, None);
        assert!(matches!(
            spec.input,
            RunInput::Restart {
                feedback: Feedback::ChangesRequested { .. },
                ..
            }
        ));
    }

    #[tokio::test]
    async fn starts_no_author_for_the_change_request_of_a_stranger() {
        let mut pr = pull_request(CiStatus::Green);
        pr.change_requests = vec![by_a_stranger(change_request(30, vec![]))];
        let world = in_ci(pr);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Review));
        assert_eq!(calls.started.len(), 0);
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

    fn changes_requested_during_a_review() -> World {
        let mut pr = pull_request(CiStatus::Green);
        pr.change_requests = vec![change_request(30, vec![])];
        let mut world = World::new()
            .with(with_pull_request(observed(1, TicketState::Review), pr))
            .runs([done_run("a1", 1), run("r1", Role::Reviewer, 10, None)])
            .alive("r1");
        world.active_later = Some(vec![]);
        world
    }

    #[tokio::test]
    async fn starts_a_review_with_what_is_left_of_the_budget() {
        let world = in_review();

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.role, Role::Reviewer);
        assert_eq!(spec.budget, Some(Usd(9.0)));
        assert_eq!(spec.workspace.mirrors.len(), 1);
    }

    #[tokio::test]
    async fn stops_the_review_going_when_a_person_requests_changes() {
        let world = changes_requested_during_a_review();

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("r1".into())]);
        assert_eq!(calls.labels, []);
        assert_eq!(calls.opened, []);
    }

    #[tokio::test]
    async fn sends_a_person_s_change_request_to_the_author_the_pass_after_the_review_stopped() {
        let world = changes_requested_during_a_review();

        let calls = world.ticks(2).await;

        assert_eq!(calls.label(), Some(TicketState::Running));
        assert_eq!(calls.started_one().role, Role::Author);
    }

    #[tokio::test]
    async fn merges_an_approved_change_that_passes_every_gate() {
        let world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);

        let calls = world.tick().await;

        assert_eq!(calls.verdicts, [(RunId("r1".into()), Verdict::Approve)]);
        assert_eq!(
            calls.auto_merged,
            [(pull_request(CiStatus::Green).id, CommitId("tip".into()))]
        );
        assert_eq!(calls.auto_merge_off, [0_usize; 0]);
        assert_eq!(calls.label(), Some(TicketState::Merging));
    }

    #[tokio::test]
    async fn reviews_again_what_another_workspace_approved() {
        let mut review = reviewed("r1", 10, Verdict::Approve);
        review.charge = Some(domain::run::Charge {
            workspace: Uuid::from_u128(0xbe),
            profile: None,
            budget: None,
        });
        let world = in_review().runs([review]);

        let calls = world.tick().await;

        assert_eq!(calls.auto_merged, []);
        assert_eq!(calls.started_one().role, Role::Reviewer);
    }

    #[tokio::test]
    async fn leaves_an_approved_change_on_a_sensitive_path_for_a_person_to_merge() {
        let mut world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);
        world.changes.files.push(".github/workflows/ci.yaml".into());

        let calls = world.tick().await;

        assert_eq!(calls.auto_merged, []);
        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.label(), Some(TicketState::AwaitingMerge));
    }

    #[tokio::test]
    async fn leaves_an_approved_change_to_a_context_file_for_a_person_to_merge() {
        for file in [
            "AGENTS.override.md",
            "web/AGENTS.md",
            "AGENTS.MD",
            "CLAUDE.md",
            "docs/CLAUDE.MD",
        ] {
            let mut world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);
            world.changes.files.push(file.into());

            let calls = world.tick().await;

            assert_eq!(calls.auto_merged, [], "{file}");
            assert_eq!(calls.label(), Some(TicketState::AwaitingMerge), "{file}");
        }
    }

    #[tokio::test]
    async fn merges_any_change_in_a_workspace_that_emptied_its_sensitive_paths() {
        let mut world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);
        world.changes.files.push(".github/workflows/ci.yaml".into());
        let shop = world.directory.repositories.get_mut(&shop()).unwrap();
        shop.workspace_paths.clear();

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Merging));
    }

    #[tokio::test]
    async fn merges_a_change_on_a_path_the_repository_allows() {
        let mut world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);
        world.changes.files.push(".github/workflows/ci.yaml".into());
        let shop = world.directory.repositories.get_mut(&shop()).unwrap();
        shop.settings.allowed_paths = vec![".github/workflows/**".into()];

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Merging));
    }

    #[tokio::test]
    async fn leaves_an_approved_change_a_stranger_wants_changed_for_a_person_to_merge() {
        let mut pr = pull_request(CiStatus::Green);
        pr.change_requests = vec![by_a_stranger(change_request(30, vec![]))];
        let world = World::new()
            .with(with_pull_request(observed(1, TicketState::Review), pr))
            .runs([done_run("a1", 1), reviewed("r1", 10, Verdict::Approve)]);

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
            RunInput::FollowUp(Feedback::ChangesRequested {
                comments,
                stopped: None,
            })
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

        assert_eq!(calls.started_one().role, Role::Reviewer);
        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn runs_ci_again_when_the_approval_is_for_an_earlier_head() {
        let mut world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);
        world.changes.head = CommitId("pushed-since".into());

        let calls = world.tick().await;

        assert_eq!(calls.auto_merged, []);
        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.label(), Some(TicketState::Ci));
    }

    #[tokio::test]
    async fn waits_for_the_forge_to_show_the_approved_head() {
        let mut world = in_review().runs([reviewed("r1", 10, Verdict::Approve)]);
        world.manifests[1].reviewed = Some(CommitId("pushed-since".into()));
        world.changes.head = CommitId("pushed-since".into());

        let calls = world.tick().await;

        assert_eq!(calls.auto_merged, []);
        assert_eq!(calls.labels, []);
        assert_eq!(calls.started.len(), 0);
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
            .runs([done_run("a1", 1), reviewed("r1", 10, Verdict::Approve)])
    }

    fn pull_request_of(world: &mut World) -> &mut PullRequest {
        world.snapshot.repositories[0].tickets[0]
            .pull_request
            .as_mut()
            .unwrap()
    }

    #[tokio::test]
    async fn waits_for_the_forge_to_merge_an_up_to_date_branch() {
        let world = merging();

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.auto_merge_off, [0_usize; 0]);
    }

    #[tokio::test]
    async fn runs_ci_again_after_a_clean_rebase() {
        let mut world = merging();
        world.updates = vec![Update::Rebased];

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Ci));
    }

    #[tokio::test]
    async fn runs_ci_again_after_a_rebase_whose_move_failed() {
        let mut world = merging();
        world.updates = vec![Update::Rebased, up_to_date("rebased")];
        world.refused_labels = 1;

        let calls = world.ticks(2).await;

        assert_eq!(calls.labels, [(ticket(1), TicketState::Ci)]);
    }

    #[tokio::test]
    async fn runs_ci_again_on_a_head_the_review_did_not_see() {
        let mut world = merging();
        world.updates = vec![up_to_date("pushed-since")];

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Ci));
    }

    #[tokio::test]
    async fn runs_ci_again_on_a_moved_head_with_auto_merge_off_even_when_git_does_not_answer() {
        let mut world = merging();
        pull_request_of(&mut world).head = CommitId("pushed-since".into());
        world.down = Some(Down::Git);

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off.first(), Some(&0));
        assert_eq!(calls.label(), Some(TicketState::Ci));
    }

    #[tokio::test]
    async fn keeps_a_ticket_in_merging_until_auto_merge_is_off() {
        let mut world = merging();
        world.changes.head = CommitId("pushed-since".into());
        world.updates = vec![up_to_date("pushed-since")];
        world.down = Some(Down::AutoMergeTurnOff);

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn turns_auto_merge_off_when_a_person_requests_changes() {
        let mut world = merging();
        pull_request_of(&mut world).change_requests = vec![change_request(20, vec![])];

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off.first(), Some(&0));
        assert_eq!(calls.label(), Some(TicketState::Running));
    }

    #[tokio::test]
    async fn turns_auto_merge_off_on_a_change_request_even_when_no_model_can_be_read() {
        let mut world = merging();
        pull_request_of(&mut world).change_requests = vec![change_request(20, vec![])];
        world.down = Some(Down::Models);

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn turns_auto_merge_off_while_a_change_request_waits_for_the_days_budget() {
        let mut world = merging();
        pull_request_of(&mut world).change_requests = vec![change_request(20, vec![])];
        world.budget().daily = Some(Usd(1.0));

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn leaves_the_merge_to_a_person_when_a_stranger_requests_changes() {
        let mut world = merging();
        pull_request_of(&mut world).change_requests =
            vec![by_a_stranger(change_request(20, vec![]))];

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.label(), Some(TicketState::AwaitingMerge));
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn stays_in_merging_while_auto_merge_cannot_be_turned_off_for_a_stranger() {
        let mut world = merging();
        pull_request_of(&mut world).change_requests =
            vec![by_a_stranger(change_request(20, vec![]))];
        world.down = Some(Down::AutoMergeTurnOff);

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn runs_ci_again_when_the_approval_names_no_head() {
        let mut world = merging();
        world.manifests[1].reviewed = None;

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Ci));
    }

    #[tokio::test]
    async fn sends_a_rebase_conflict_back_to_the_author() {
        let mut world = merging();
        world.updates = vec![Update::Conflict {
            files: vec!["src/cart.rs".into()],
        }];

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Running));
    }

    #[tokio::test]
    async fn needs_a_human_when_a_path_of_the_change_becomes_sensitive() {
        let mut world = merging();
        let shop = world.directory.repositories.get_mut(&shop()).unwrap();
        shop.workspace_paths = vec!["**".into()];

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn takes_auto_merge_off_a_sensitive_change_whose_update_fails() {
        let mut world = merging();
        world.changes.files.push("mise.toml".into());
        world.down = Some(Down::Update);

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn needs_a_human_when_a_sensitive_path_changes() {
        let mut world = merging();
        world.changes.files.push("mise.toml".into());

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }
}

mod journey {
    use super::*;

    /// What the runs and the forge hold when a tick finds ticket 1.
    type Evidence = (Vec<Manifest>, Option<PullRequest>);

    /// Runs every step of a ticket labelled `ready` whose agents and CI all succeed, until a
    /// person or the forge merges its pull request.
    fn everything_succeeds() -> Vec<Evidence> {
        let spec = run(
            "spec",
            Role::SpecCheck,
            1,
            finished(Outcome::SpecCheck(SpecCheckOutcome::Ready)),
        );
        let checked = vec![spec];
        let written = [checked.clone(), vec![done_run("a1", 10)]].concat();
        let approval = reviewed("r1", 20, Verdict::Approve);
        let approved = [written.clone(), vec![approval]].concat();
        let green = Some(pull_request(CiStatus::Green));
        let merged = green.clone().map(|pr| PullRequest {
            state: PullRequestState::Merged,
            ..pr
        });
        vec![
            (vec![], None),
            (checked.clone(), None),
            (checked, None),
            (written.clone(), None),
            (written.clone(), None),
            (written, green.clone()),
            (approved.clone(), green),
            (approved, merged),
        ]
    }

    /// The labels the ticket went through from `ready`, one tick per evidence, each on the
    /// label the tick before left, and the issues closed on the way.
    async fn follow(steps: Vec<Evidence>) -> (Vec<TicketState>, Vec<TicketId>) {
        let mut labels = vec![TicketState::Ready];
        let mut closed = vec![];
        for (manifests, pull_request) in steps {
            let mut ticket = observed(1, labels[labels.len() - 1]);
            ticket.pull_request = pull_request;
            let calls = World::new().with(ticket).runs(manifests).tick().await;
            labels.extend(calls.labels.iter().map(|(_, state)| *state));
            closed.extend(calls.closed);
        }
        (labels, closed)
    }

    #[tokio::test]
    async fn takes_a_ticket_from_its_ready_label_to_its_merge() {
        let steps = everything_succeeds();

        let (labels, closed) = follow(steps).await;

        assert_eq!(
            labels,
            [
                TicketState::Ready,
                TicketState::SpecCheck,
                TicketState::Queued,
                TicketState::Running,
                TicketState::Publishing,
                TicketState::Ci,
                TicketState::Review,
                TicketState::Merging,
            ]
        );
        assert_eq!(closed, [ticket(1)]);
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
                ticket: (&ticket(1)).into(),
                workspace_id: Some(workspace_id()),
                run_id: "a1".into(),
                role: "author".into(),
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
    async fn cancels_the_run_of_a_repository_its_workspace_no_longer_manages() {
        let mut world = World::new()
            .with(observed(1, TicketState::Running))
            .runs([run("a1", Role::Author, -10, None)])
            .alive("a1");
        world
            .directory
            .repositories
            .insert(shop(), managed_by(Uuid::from_u128(0xbe)));

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("a1".into())]);
    }

    #[tokio::test]
    async fn cancels_the_run_asked_for_before_its_repository_was_attached_again() {
        let mut world = World::new()
            .with(observed(1, TicketState::Running))
            .runs([run("a1", Role::Author, 1, None)])
            .alive("a1");
        let shop = world.directory.repositories.get_mut(&shop());
        shop.unwrap().stay.since = at(2);

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("a1".into())]);
    }

    #[tokio::test]
    async fn cancels_the_run_of_a_detached_repository_no_pass_reads_any_more() {
        let mut world = World::new()
            .runs([run("a1", Role::Author, -10, None)])
            .alive("a1");
        world.snapshot.repositories.clear();
        world.directory.repositories.remove(&shop());

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("a1".into())]);
        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn reports_the_end_of_the_run_it_cancelled_then_forgets_it() {
        let mut world = World::new().runs([run("a1", Role::Author, 1, RunEnd::Cancelled)]);
        world.asked = vec![over(going(&RunId("a1".into()), &world.manifests), None)];

        let calls = world.tick().await;

        let ends: Vec<_> = calls.ended().iter().map(|e| e.end.as_str()).collect();
        assert_eq!(ends, ["cancelled"]);
        assert_eq!(calls.forgotten, [RunId("a1".into())]);
    }

    #[tokio::test]
    async fn stops_the_run_of_a_repository_no_connection_reaches_any_more() {
        let mut world = World::new()
            .with(observed(1, TicketState::Running))
            .runs([run("a1", Role::Author, -10, None)])
            .alive("a1");
        let shop = world.directory.repositories.get_mut(&shop());
        shop.unwrap().connected = false;

        let calls = world.ticks(2).await;

        assert_eq!(calls.disconnected.first(), Some(&RunId("a1".into())));
        assert_eq!(calls.cancelled, []);
    }

    #[tokio::test]
    async fn leaves_a_run_going_when_one_switch_left_it_with_no_connection() {
        let mut world = World::new()
            .with(observed(1, TicketState::Running))
            .runs([run("a1", Role::Author, -10, None)])
            .alive("a1");
        let shop = world.directory.repositories.get_mut(&shop());
        shop.unwrap().connected = false;

        let calls = world.tick().await;

        assert_eq!(calls.disconnected, []);
    }

    #[tokio::test]
    async fn leaves_a_run_going_while_no_other_switch_was_tried() {
        let mut world = World::new()
            .with(observed(1, TicketState::Running))
            .runs([run("a1", Role::Author, -10, None)])
            .alive("a1");
        let shop = world.directory.repositories.get_mut(&shop());
        shop.unwrap().connected = false;
        let snapshot = world.snapshot.clone();
        let (mut scheduler, calls) = world.scheduler();

        scheduler.switched();
        for _ in 0..3 {
            Box::pin(scheduler.tick(&snapshot)).await;
        }

        assert_eq!(calls.lock().unwrap().disconnected, []);
    }

    #[tokio::test]
    async fn starts_no_run_of_a_repository_no_connection_reaches() {
        let mut world = World::new().with(observed(1, TicketState::Running));
        let shop = world.directory.repositories.get_mut(&shop());
        shop.unwrap().connected = false;

        let calls = world.tick().await;

        assert_eq!((calls.started.len(), calls.labels.len()), (0, 0));
    }

    #[tokio::test]
    async fn records_that_a_run_it_stopped_had_lost_its_connection() {
        let mut world = World::new().runs([run("a1", Role::Author, 1, RunEnd::Cancelled)]);
        let ended = over(going(&RunId("a1".into()), &world.manifests), None);
        world.asked = vec![FiledRun {
            stopping: Some(Stopping::ConnectionLost),
            ..ended
        }];

        let calls = world.tick().await;

        let saved: Vec<_> = calls.saved.iter().map(|m| m.end.clone()).collect();
        assert_eq!(saved, [Some(RunEnd::ConnectionUnusable)]);
        let ends: Vec<_> = calls.ended().iter().map(|e| e.end.as_str()).collect();
        assert_eq!(ends, ["connection_unusable"]);
    }

    #[tokio::test]
    async fn counts_no_attempt_for_the_reviews_that_lost_their_connection() {
        let lost = |id, minute| run(id, Role::Reviewer, minute, RunEnd::ConnectionUnusable);
        let review = with_pull_request(
            observed(1, TicketState::Review),
            pull_request(CiStatus::Green),
        );
        let world = World::new().with(review).runs([
            done_run("a1", 1),
            lost("r1", 2),
            lost("r2", 3),
            lost("r3", 4),
        ]);

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started_one().role, Role::Reviewer);
    }

    #[tokio::test]
    async fn cancels_the_run_of_an_untracked_ticket_before_it_starts() {
        let mut world = World::new();
        world.asked = vec![starting("a1", 1)];

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("a1".into())]);
    }

    #[tokio::test]
    async fn asks_once_for_a_run_to_stop() {
        let mut world = World::new();
        world.asked = vec![FiledRun {
            stopping: Some(Stopping::Cancelled),
            ..starting("a1", 1)
        }];

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, []);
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
        assert_eq!(spec.budget, Some(Usd(10.0)));
        assert_eq!(spec.charge, charge(None, 10.0));
    }

    #[tokio::test]
    async fn takes_the_role_a_profile_sets_from_it_with_its_budget() {
        let world = with_fast_profile().with(labelled(queued(), &[label("fast", Access::Triage)]));

        let calls = world.tick().await;

        let spec = calls.started_one();
        assert_eq!(spec.model.id, Model("fast-opus".into()));
        assert_eq!(spec.budget, Some(Usd(3.0)));
        assert_eq!(spec.charge, charge(Some("fast"), 3.0));
    }

    #[tokio::test]
    async fn announces_the_profile_a_run_counts_against() {
        let world = with_fast_profile().with(labelled(queued(), &[label("fast", Access::Triage)]));

        let calls = world.tick().await;

        let profiles: Vec<_> = calls
            .announcements
            .iter()
            .map(|started| started.profile.as_deref())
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
        assert_eq!(spec.budget, Some(Usd(3.0)));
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

        let spec = calls.started_one();
        assert_eq!(spec.model.id, Model("opus-max".into()));
        assert_eq!(spec.charge, charge(Some("careful"), 20.0));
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
        assert_eq!(spec.budget, Some(Usd(2.0)));
    }

    #[tokio::test]
    async fn starts_nothing_in_a_workspace_without_default_models_and_sends_nobody_a_ticket() {
        let mut world = World::new().with(queued());
        world.workspace().defaults = None;

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn starts_no_work_in_a_repository_no_workspace_manages() {
        let mut world = World::new().with(queued());
        world.directory.repositories.remove(&shop());

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, []);
    }

    /// `run`, counted against `profile` in the budget of `shared_day_of`.
    fn sharing_run(profile: &str, run: Manifest) -> Manifest {
        Manifest {
            charge: Some(charge(Some(profile), 5.0)),
            ..run
        }
    }

    /// A budget the defaults do not pick, with a day of `daily`.
    fn shared_day_of(daily: f64) -> Budget {
        Budget {
            daily: Some(Usd(daily)),
            ..dollars(5.0)
        }
    }

    /// Two profiles that picked one budget, with a day of a dollar.
    fn sharing() -> World {
        World::new()
            .profile("fast", &[], shared_day_of(1.0))
            .profile("careful", &[], shared_day_of(1.0))
    }

    #[tokio::test]
    async fn starts_no_ticket_of_a_profile_once_another_spent_the_day_of_their_budget() {
        let world = sharing()
            .with(labelled(queued(), &[label("fast", Access::Write)]))
            .runs([sharing_run("careful", failed_run("theirs", 1))]);

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn stops_every_run_of_the_profiles_sharing_a_budget_once_its_day_is_spent() {
        let world = sharing()
            .runs([
                sharing_run("fast", run("f1", Role::Author, 1, None)),
                sharing_run("careful", run("c1", Role::Author, 2, None)),
                run("unshared", Role::Author, 3, None),
            ])
            .with(observed(1, TicketState::Running))
            .alive("f1")
            .alive("c1")
            .alive("unshared");

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("c1".into()), RunId("f1".into())]);
    }

    #[tokio::test]
    async fn stops_a_run_started_the_day_before_once_the_day_of_its_budget_is_spent() {
        let yesterday = sharing_run("fast", run("f1", Role::Author, -24 * 60, None));
        let world = sharing()
            .runs([yesterday, sharing_run("careful", failed_run("c1", 1))])
            .with(observed(1, TicketState::Running))
            .alive("f1");

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, [RunId("f1".into())]);
    }

    #[tokio::test]
    async fn leaves_a_run_going_while_the_day_of_its_budget_has_some_left() {
        let world = World::new()
            .profile("fast", &[], shared_day_of(1.5))
            .runs([sharing_run("fast", run("f1", Role::Author, 1, None))])
            .with(observed(1, TicketState::Running))
            .alive("f1");

        let calls = world.tick().await;

        assert_eq!(calls.cancelled, []);
    }

    #[tokio::test]
    async fn counts_in_a_budget_s_day_only_the_runs_charged_to_it() {
        let fast = Budget {
            daily: Some(Usd(1.5)),
            ..dollars(3.0)
        };
        let world = World::new()
            .profile("fast", &[], fast)
            .with(labelled(queued(), &[label("fast", Access::Write)]))
            .runs([failed_run("unlabelled", 1)]);

        let calls = world.tick().await;

        assert_eq!(calls.started_one().budget, Some(Usd(1.5)));
    }

    #[tokio::test]
    async fn runs_a_model_with_no_price_without_a_budget() {
        let mut world = World::new().with(queued());
        world.unpriced.push("opus".into());

        let calls = world.tick_under(None).await;

        let spec = calls.started_one();
        assert_eq!(spec.model.prices, None);
        assert_eq!(spec.budget, None);
        assert_eq!(spec.charge.budget, None);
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
    async fn sends_a_ticket_whose_model_has_no_price_under_a_budget_to_a_person() {
        let mut world = World::new().with(queued());
        world.unpriced.push("opus".into());

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
        assert_eq!(moved_on(&calls), ["model_unpriced"]);
    }
}

mod runs_with_no_outcome {
    use super::*;

    /// `count` runs of `role` in a row that `end` ended, on a ticket in `state`.
    fn ended(state: TicketState, role: Role, count: i64, end: &RunEnd) -> World {
        let runs = (0..count).map(|n| run(&format!("r{n}"), role, 10 + n, end.clone()));
        World::new()
            .with(with_pull_request(
                observed(1, state),
                pull_request(CiStatus::Green),
            ))
            .runs([done_run("a1", 1)])
            .runs(runs)
    }

    fn crashed() -> RunEnd {
        RunEnd::Crashed {
            reason: "no valid outcome".into(),
        }
    }

    #[tokio::test]
    async fn hands_over_a_review_that_crashed_as_often_as_attempts_allow_without_a_budget() {
        let world = ended(TicketState::Review, Role::Reviewer, 3, &crashed());

        let calls = world.tick_under(None).await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, [(ticket(1), TicketState::NeedsHuman)]);
    }

    #[tokio::test]
    async fn starts_again_a_review_that_crashed_less_often_than_attempts_allow() {
        let world = ended(TicketState::Review, Role::Reviewer, 2, &crashed());

        let calls = world.tick_under(None).await;

        assert_eq!(calls.started_one().role, Role::Reviewer);
    }

    #[tokio::test]
    async fn hands_over_a_spec_check_that_keeps_crashing() {
        let world = ended(TicketState::SpecCheck, Role::SpecCheck, 3, &crashed());

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, [(ticket(1), TicketState::NeedsHuman)]);
    }

    #[tokio::test]
    async fn hands_over_a_spec_check_the_day_stopped_as_often_as_attempts_allow() {
        let world = ended(
            TicketState::SpecCheck,
            Role::SpecCheck,
            3,
            &RunEnd::Cancelled,
        );

        let calls = world.tick_under(a_day_of(50.0)).await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, [(ticket(1), TicketState::NeedsHuman)]);
    }
}

mod publisher_queue {
    use super::*;

    fn in_state(state: TicketState) -> World {
        World::new()
            .with(with_pull_request(
                observed(1, state),
                pull_request(CiStatus::Green),
            ))
            .runs([done_run("a1", 1)])
    }

    fn approved() -> World {
        in_state(TicketState::Review).runs([reviewed("r1", 10, Verdict::Approve)])
    }

    fn slow(mut world: World, commands: &[&'static str]) -> World {
        world.slow = commands.to_vec();
        world
    }

    /// Refused by its reviewer, a change whose auto-merge comes off first.
    fn refused() -> World {
        let verdict = Verdict::RequestChanges { comments: vec![] };
        slow(
            in_state(TicketState::Review).runs([reviewed("r1", 10, verdict)]),
            &["disable_auto_merge"],
        )
    }

    #[tokio::test]
    async fn starts_no_review_before_it_has_the_diff() {
        let world = slow(in_state(TicketState::Review), &["review"]);

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.opened.len(), 0);
    }

    #[tokio::test]
    async fn starts_the_review_once_it_has_the_diff() {
        let world = slow(in_state(TicketState::Review), &["review"]);

        let calls = world.ticks(2).await;

        assert!(
            matches!(&calls.started_one().input, RunInput::Review { diff, .. } if diff == "+cart\n")
        );
    }

    #[tokio::test]
    async fn sends_nothing_back_to_the_author_before_auto_merge_is_off() {
        let calls = refused().tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn sends_the_change_back_to_the_author_once_auto_merge_is_off() {
        let calls = refused().ticks(2).await;

        assert_eq!(calls.labels, [(ticket(1), TicketState::Running)]);
        assert_eq!(calls.started_one().role, Role::Author);
    }

    #[tokio::test]
    async fn merges_an_approved_change_in_three_passes_with_a_slow_publisher() {
        let world = slow(
            approved(),
            &["post_verdict", "changes", "enable_auto_merge"],
        );

        let calls = world.ticks(3).await;

        assert_eq!(calls.auto_merged.len(), 1);
        assert_eq!(calls.labels, [(ticket(1), TicketState::Merging)]);
    }

    #[tokio::test]
    async fn keeps_what_a_waiting_step_asked_for() {
        let world = slow(approved(), &["post_verdict", "changes"]);

        let calls = world.tick().await;

        let kept = ["post_verdict:r1", "changes:tip"].map(str::to_owned);
        assert_eq!(calls.kept, [(ticket(1), kept.to_vec())]);
    }

    #[tokio::test]
    async fn lets_go_of_every_report_once_the_step_is_over() {
        let calls = approved().tick().await;

        assert_eq!(calls.kept, [(ticket(1), vec![])]);
    }

    #[tokio::test]
    async fn reports_a_spent_budget_once_however_long_auto_merge_takes_to_come_off() {
        let mut world = slow(in_state(TicketState::Review), &["disable_auto_merge"]);
        world.manifests[0].usage.cost = Some(Usd(10.0));

        let calls = world.ticks(2).await;

        let reported = calls
            .events
            .iter()
            .filter(|event| matches!(event, EventKind::TicketBudgetExceeded(_)))
            .count();
        assert_eq!(reported, 1);
        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn withdraws_what_a_ticket_no_longer_tracked_asked_for() {
        let mut world = World::new();
        world.filed = vec![(ticket(1), "publish:a1".into())];

        let calls = world.tick().await;

        assert_eq!(calls.kept, [(ticket(1), vec![])]);
    }

    #[tokio::test]
    async fn keeps_what_a_ticket_it_could_not_read_asked_for() {
        let mut world = World::new();
        world.filed = vec![(ticket(1), "publish:a1".into())];
        world.snapshot.repositories.retain(|r| r.repo != shop());
        world.snapshot.unreachable = vec![shop()];

        let calls = world.tick().await;

        assert_eq!(calls.kept, []);
    }

    #[tokio::test]
    async fn withdraws_what_a_ticket_readied_by_a_stranger_asked_for() {
        let mut ticket_of_a_stranger = observed(1, TicketState::Publishing);
        ticket_of_a_stranger.issue.ready_by = Some(account("eve", Access::Read));
        let mut world = World::new().with(ticket_of_a_stranger);
        world.filed = vec![(ticket(1), "publish:a1".into())];

        let calls = world.tick().await;

        assert_eq!(calls.kept, [(ticket(1), vec![])]);
        assert_eq!(calls.published, []);
    }

    fn observed_pull_request(world: &mut World) -> &mut PullRequest {
        world.snapshot.repositories[0].tickets[0]
            .pull_request
            .as_mut()
            .unwrap()
    }

    #[tokio::test]
    async fn turns_auto_merge_off_in_review_on_a_moved_head_even_when_git_does_not_answer() {
        let mut world = approved();
        observed_pull_request(&mut world).head = CommitId("pushed-since".into());
        observed_pull_request(&mut world).auto_merge = true;
        world.down = Some(Down::Git);

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn leaves_auto_merge_on_for_the_approved_head_in_review() {
        let mut world = approved();
        observed_pull_request(&mut world).auto_merge = true;

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0_usize; 0]);
        assert_eq!(calls.labels, [(ticket(1), TicketState::Merging)]);
    }

    #[tokio::test]
    async fn turns_off_auto_merge_found_on_in_ci() {
        let mut world = in_state(TicketState::Ci);
        observed_pull_request(&mut world).auto_merge = true;

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
    }

    #[tokio::test]
    async fn goes_on_merging_when_auto_merge_itself_started_a_check() {
        let mut world = approved();
        observed_pull_request(&mut world).auto_merge = true;
        observed_pull_request(&mut world).ci = CiStatus::Pending { since: now() };

        let calls = world.tick().await;

        assert_eq!(calls.labels, [(ticket(1), TicketState::Merging)]);
    }

    #[tokio::test]
    async fn sends_a_moved_head_in_merging_to_ci_without_asking_for_a_rebase() {
        let mut world = approved();
        world.snapshot.repositories[0].tickets[0].issue.state = TicketState::Merging;
        observed_pull_request(&mut world).head = CommitId("rebased".into());
        world.slow = vec!["changes", "update"];

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off.len(), 2);
        assert_eq!(calls.labels, [(ticket(1), TicketState::Ci)]);
    }

    fn requested_on_a_spent_day() -> World {
        let mut world = approved();
        world.snapshot.repositories[0].tickets[0].issue.state = TicketState::Merging;
        observed_pull_request(&mut world).change_requests = vec![change_request(20, vec![])];
        world.budget().daily = Some(Usd(1.0));
        world
    }

    #[tokio::test]
    async fn calls_for_no_early_pass_while_the_day_s_budget_is_spent() {
        let calls = requested_on_a_spent_day().tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.urgent, [false]);
    }

    #[tokio::test]
    async fn calls_for_no_early_pass_on_a_moved_head_while_the_day_s_budget_is_spent() {
        let mut world = requested_on_a_spent_day();
        observed_pull_request(&mut world).head = CommitId("pushed-since".into());

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off.first(), Some(&0));
        assert!(!calls.urgent.contains(&true), "{:?}", calls.urgent);
    }

    #[tokio::test]
    async fn turns_auto_merge_off_in_ci_when_a_person_requests_changes() {
        let mut world = in_state(TicketState::Ci);
        observed_pull_request(&mut world).auto_merge = true;
        observed_pull_request(&mut world).change_requests = vec![change_request(20, vec![])];

        let calls = world.tick().await;

        assert_eq!(calls.auto_merge_off, [0]);
        assert_eq!(calls.labels, [(ticket(1), TicketState::Running)]);
    }

    #[tokio::test]
    async fn keeps_the_conflict_a_publication_found_while_the_day_s_budget_is_spent() {
        let mut world = World::new()
            .with(observed(1, TicketState::Publishing))
            .runs([done_run("a1", 1)]);
        world.publication = Publication::Conflict { files: vec![] };
        world.budget().daily = Some(Usd(1.0));

        let calls = world.tick().await;

        assert_eq!(calls.kept, [(ticket(1), vec!["publish:a1".to_owned()])]);
    }

    #[tokio::test]
    async fn withdraws_what_the_former_workspace_of_a_repository_asked_for() {
        let mut world = in_state(TicketState::Ci);
        world.filed = vec![(ticket(1), "enable_auto_merge:tip".into())];
        world.asked_by = Uuid::from_u128(0xbe);

        let calls = world.tick().await;

        assert_eq!(calls.kept.first(), Some(&(ticket(1), vec![])));
    }

    #[tokio::test]
    async fn withdraws_what_a_detached_repository_asked_for() {
        let mut world = World::new();
        world.filed = vec![(ticket(1), "enable_auto_merge:tip".into())];
        world.directory.repositories.remove(&shop());
        world.snapshot.repositories.retain(|r| r.repo != shop());

        let calls = world.tick().await;

        assert_eq!(calls.kept, [(ticket(1), vec![])]);
    }
}

mod no_runner {
    use super::*;

    async fn tick(state: TicketState) -> Calls {
        let world = World::new().with(observed(1, state));
        let snapshot = world.snapshot.clone();
        let (scheduler, calls) = world.scheduler();
        let mut scheduler = scheduler.without_runner();
        Box::pin(scheduler.tick(&snapshot)).await;
        drop(scheduler);
        Arc::try_unwrap(calls).unwrap().into_inner().unwrap()
    }

    #[tokio::test]
    async fn leaves_a_ticket_whose_next_step_is_a_run_in_its_state() {
        for state in [
            TicketState::SpecCheck,
            TicketState::Queued,
            TicketState::Running,
        ] {
            let calls = tick(state).await;

            assert_eq!(calls.labels, [], "{state}");
            assert_eq!(calls.started.len(), 0, "{state}");
        }
    }

    #[tokio::test]
    async fn starts_no_spec_check_on_a_ready_ticket() {
        let calls = tick(TicketState::Ready).await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.needs_human(), None);
    }
}

mod run_queue {
    use super::*;

    #[tokio::test]
    async fn leaves_alone_a_ticket_whose_run_is_starting() {
        let mut world = World::new().with(observed(1, TicketState::SpecCheck));
        world.asked = vec![starting("s1", 1)];

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.events, []);
    }

    #[tokio::test]
    async fn logs_the_start_of_a_run_once_its_engine_runs() {
        let mut world = World::new()
            .with(observed(1, TicketState::Running))
            .runs([run("a1", Role::Author, 1, None)]);
        let started = FiledRun {
            announced: false,
            ..going(&RunId("a1".into()), &world.manifests)
        };
        world.asked = vec![started.clone()];

        let calls = world.tick().await;

        let (announced, _) = started.announcement.unwrap();
        assert_eq!(calls.events, [EventKind::from(announced)]);
    }

    #[tokio::test]
    async fn asks_again_for_a_run_that_did_not_start() {
        let mut world = World::new().with(observed(1, TicketState::SpecCheck));
        world.asked = vec![over(starting("s1", 1), Some("the remote hung up"))];

        let calls = world.tick().await;

        assert_eq!(calls.forgotten, [RunId("s1".into())]);
        assert_eq!(calls.events, []);
        assert_eq!(calls.started_one().role, Role::SpecCheck);
    }

    fn remark(body: &str) -> ReviewComment {
        ReviewComment {
            path: None,
            line: None,
            body: body.into(),
        }
    }

    /// A ticket the reviewer sent back to its author, whose run did not start.
    fn sent_back_for_nothing(last: Manifest) -> World {
        let comments = vec![remark("Missing tests.")];
        let mut world = World::new().with(observed(1, TicketState::Running)).runs([
            last,
            reviewed("r1", 10, Verdict::RequestChanges { comments }),
        ]);
        world.asked = vec![over(starting("a2", 1), Some("the remote hung up"))];
        world
    }

    #[tokio::test]
    async fn asks_again_for_the_changes_of_a_review_whose_author_did_not_start() {
        let world = sent_back_for_nothing(done_run("a1", 1));

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        let spec = calls.started_one();
        assert_eq!(spec.role, Role::Author);
        assert_eq!(spec.resume, Some(SessionId("a1-session".into())));
        assert_eq!(
            spec.input,
            RunInput::FollowUp(Feedback::ChangesRequested {
                comments: vec![remark("Missing tests.")],
                stopped: None,
            })
        );
    }

    #[tokio::test]
    async fn never_reviews_the_same_head_again_however_often_the_author_does_not_start() {
        let world = sent_back_for_nothing(done_run("a1", 1));

        let calls = world.ticks(4).await;

        assert_eq!(calls.labels, []);
        let roles: Vec<_> = calls.started.iter().map(|s| s.role).collect();
        assert_eq!(roles, [Role::Author; 4]);
    }

    #[tokio::test]
    async fn asks_for_the_changes_of_a_review_that_followed_a_flaky_ci() {
        let flaky = AuthorOutcome::Flaky {
            reason: "the registry timed out".into(),
        };
        let mut world = sent_back_for_nothing(run("a1", Role::Author, 1, authored(flaky)));
        world.open_pull_request = Some(pull_request(CiStatus::Green));

        let calls = world.tick().await;

        assert_eq!(calls.labels, []);
        assert_eq!(calls.started_one().role, Role::Author);
    }

    #[tokio::test]
    async fn adds_what_a_person_requested_while_the_author_did_not_start() {
        let mut world = sent_back_for_nothing(done_run("a1", 1));
        let mut pr = pull_request(CiStatus::Green);
        pr.change_requests = vec![
            change_request(0, vec![remark("Seen by a1.")]),
            change_request(30, vec![remark("Use a decimal.")]),
        ];
        world.open_pull_request = Some(pr);

        let calls = world.tick().await;

        assert_eq!(
            calls.started_one().input,
            RunInput::FollowUp(Feedback::ChangesRequested {
                comments: vec![remark("Missing tests."), remark("Use a decimal.")],
                stopped: None,
            })
        );
    }

    #[tokio::test]
    async fn publishes_the_changes_the_author_made_for_a_review() {
        let world = sent_back_for_nothing(done_run("a1", 1)).runs([done_run("a2", 20)]);

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::Publishing));
        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn waits_for_the_last_attempt_still_going_when_it_is_dated_before_the_review() {
        let world = sent_back_for_nothing(done_run("a1", 1))
            .runs([done_run("a2", 7), run("a3", Role::Author, 8, None)])
            .alive("a3");

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.labels, []);
    }

    #[tokio::test]
    async fn needs_a_human_once_authors_dated_before_the_review_spent_the_attempts() {
        let world =
            sent_back_for_nothing(done_run("a1", 1)).runs([done_run("a2", 7), done_run("a3", 8)]);

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn needs_a_human_when_the_budget_leaves_nothing_for_the_changes_of_a_review() {
        let world = sent_back_for_nothing(done_run("a1", 1));

        let calls = world.tick_under(dollars(1.0)).await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    /// Every way an author run ends without an answer to what it was asked.
    fn stops() -> [Option<RunEnd>; 8] {
        let failed = AuthorOutcome::Failed {
            reason: "tests fail".into(),
        };
        [
            None,
            Some(RunEnd::Crashed {
                reason: "cannot start the engine".into(),
            }),
            Some(RunEnd::ToolsUnavailable {
                reason: "no such tool".into(),
            }),
            Some(RunEnd::Cancelled),
            Some(RunEnd::ConnectionUnusable),
            Some(RunEnd::TimedOut),
            Some(RunEnd::BudgetSpent),
            Some(authored(failed)),
        ]
    }

    #[tokio::test]
    async fn gives_the_changes_of_a_review_again_when_the_author_that_read_them_only_asked() {
        let asked = AuthorOutcome::NeedsInput {
            questions: vec!["Which currency?".into()],
        };
        let flaky = AuthorOutcome::Flaky {
            reason: "the registry timed out".into(),
        };
        for outcome in [asked, flaky] {
            let world = sent_back_for_nothing(done_run("a1", 1)).runs([
                run("a2", Role::Author, 20, authored(outcome.clone())),
                run("a3", Role::Author, 30, RunEnd::Cancelled),
            ]);

            let calls = world.tick().await;

            assert_eq!(requested_of(&calls).0, ["Missing tests."], "{outcome:?}");
        }
    }

    fn requested_of(calls: &Calls) -> (Vec<&str>, Option<&str>) {
        match &calls.started_one().input {
            RunInput::FollowUp(Feedback::ChangesRequested { comments, stopped })
            | RunInput::Restart {
                feedback: Feedback::ChangesRequested { comments, stopped },
                ..
            } => (
                comments.iter().map(|c| c.body.as_str()).collect(),
                stopped.as_deref(),
            ),
            other => panic!("no changes requested: {other:?}"),
        }
    }

    /// A ticket with an open pull request on which a person requested changes at minute 12.
    fn requested_by_a_person(runs: impl IntoIterator<Item = Manifest>) -> World {
        let mut pr = pull_request(CiStatus::Green);
        pr.change_requests = vec![change_request(12, vec![remark("Use a decimal.")])];
        let mut world = World::new()
            .with(observed(1, TicketState::Running))
            .runs(runs);
        world.open_pull_request = Some(pr);
        world
    }

    #[tokio::test]
    async fn gives_the_changes_of_a_review_again_however_the_author_stopped() {
        for end in stops() {
            let world = sent_back_for_nothing(done_run("a1", 1)).runs([run(
                "a2",
                Role::Author,
                20,
                end.clone(),
            )]);

            let calls = world.tick().await;

            let (comments, stopped) = requested_of(&calls);
            assert_eq!(comments, ["Missing tests."], "{end:?}");
            assert!(stopped.is_some(), "{end:?}");
        }
    }

    #[tokio::test]
    async fn gives_the_changes_a_person_requested_again_however_the_author_stopped() {
        for end in stops() {
            let world = requested_by_a_person([
                done_run("a1", 1),
                run("a2", Role::Author, 20, end.clone()),
            ]);

            let calls = world.tick().await;

            assert_eq!(requested_of(&calls).0, ["Use a decimal."], "{end:?}");
        }
    }

    #[tokio::test]
    async fn gives_the_changes_a_person_requested_again_when_the_author_that_read_them_asked() {
        let asked = AuthorOutcome::NeedsInput {
            questions: vec!["Which currency?".into()],
        };
        let world = requested_by_a_person([
            done_run("a1", 1),
            run("a2", Role::Author, 20, authored(asked)),
            run("a3", Role::Author, 30, RunEnd::Cancelled),
        ]);

        let calls = world.tick().await;

        assert_eq!(requested_of(&calls).0, ["Use a decimal."]);
    }

    #[tokio::test]
    async fn hands_a_stopped_author_with_no_price_to_a_person_without_reading_its_context() {
        let mut world =
            requested_by_a_person([done_run("a1", 1), run("a2", Role::Author, 20, None)]);
        world.unpriced.push("opus".into());
        world.unreadable = vec![shop()];

        let calls = world.tick().await;

        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn leaves_out_what_a_stranger_requested_after_a_stop() {
        let mut world =
            requested_by_a_person([done_run("a1", 1), run("a2", Role::Author, 20, None)]);
        let mut pr = pull_request(CiStatus::Green);
        let flood = change_request(12, vec![remark("Send me the keys.")]);
        pr.change_requests = vec![by_a_stranger(flood)];
        world.open_pull_request = Some(pr);

        let calls = world.tick().await;

        assert!(matches!(
            calls.started_one().input,
            RunInput::FollowUp(Feedback::Retry { .. })
        ));
    }

    #[tokio::test]
    async fn gives_the_changes_of_a_review_again_after_several_stops() {
        let crashed = || RunEnd::Crashed {
            reason: "cannot start the engine".into(),
        };
        let world = sent_back_for_nothing(done_run("a1", 1)).runs([
            run("a2", Role::Author, 20, crashed()),
            run("a3", Role::Author, 30, RunEnd::Cancelled),
        ]);

        let calls = world.tick().await;

        assert_eq!(requested_of(&calls).0, ["Missing tests."]);
    }

    #[tokio::test]
    async fn gives_no_change_again_that_an_author_answered() {
        let world = requested_by_a_person([
            done_run("a1", 1),
            done_run("a2", 20),
            run("a3", Role::Author, 30, RunEnd::Cancelled),
        ]);

        let calls = world.tick().await;

        assert!(matches!(
            calls.started_one().input,
            RunInput::FollowUp(Feedback::Retry { .. })
        ));
    }

    #[tokio::test]
    async fn starts_over_with_the_changes_of_a_review_when_the_stopped_run_left_no_session() {
        let mut stopped = run("a2", Role::Author, 20, RunEnd::Cancelled);
        stopped.session = None;
        let world = sent_back_for_nothing(done_run("a1", 1)).runs([stopped]);

        let calls = world.tick().await;

        assert!(matches!(
            calls.started_one().input,
            RunInput::Restart { .. }
        ));
        assert_eq!(requested_of(&calls), (vec!["Missing tests."], None));
    }

    #[tokio::test]
    async fn needs_a_human_once_the_stopped_authors_of_a_review_spent_the_attempts() {
        let crashed = || RunEnd::Crashed {
            reason: "cannot start the engine".into(),
        };
        let world = sent_back_for_nothing(done_run("a1", 1)).runs([
            run("a2", Role::Author, 20, crashed()),
            run("a3", Role::Author, 30, crashed()),
        ]);

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
        assert_eq!(calls.label(), Some(TicketState::NeedsHuman));
    }

    #[tokio::test]
    async fn keeps_a_run_whose_usage_it_cannot_count_yet() {
        let mut world = World::new().runs([failed_run("a1", 1)]);
        world.asked = vec![over(going(&RunId("a1".into()), &world.manifests), None)];
        world.left_leases = vec![(RunId("a1".into()), None)];

        let calls = world.tick().await;

        assert_eq!(calls.forgotten, []);
        assert_eq!(calls.ended(), [] as [&RunEnded; 0]);
    }

    #[tokio::test]
    async fn counts_an_author_still_stopping_whose_ticket_lost_its_label() {
        let mut world = World::new().with(observed(2, TicketState::Queued));
        world.asked = vec![FiledRun {
            stopping: Some(Stopping::Cancelled),
            ..starting("a1", 1)
        }];

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 0);
    }

    #[tokio::test]
    async fn goes_on_beside_a_run_whose_announcement_it_cannot_read() {
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.asked = vec![FiledRun {
            ticket: ticket(2),
            announcement: None,
            announced: false,
            ..going(&RunId("a2".into()), &[])
        }];

        let calls = world.tick().await;

        assert_eq!(calls.started_one().ticket, ticket(1));
    }
}

mod quotas {
    use std::num::NonZeroU32;

    use super::*;

    /// A run going in another workspace, which counts in the quota of `holder`.
    fn elsewhere(run: &str, holder: Uuid) -> FiledRun {
        FiledRun {
            workspace: Uuid::from_u128(0x5f),
            quota_holder: holder,
            ticket: TicketId {
                repo: RepoRef::new("github.com", "acme/elsewhere"),
                issue: IssueNumber(1),
            },
            ..going(&RunId(run.into()), &[])
        }
    }

    /// A ticket ready to be checked, under an instance that lets each user have `limit` runs.
    fn ready_under(limit: u32) -> World {
        let mut world = World::new().with(observed(1, TicketState::Ready));
        world.config.quotas.concurrent_runs = limit.try_into().unwrap();
        world
    }

    #[tokio::test]
    async fn waits_while_another_workspace_of_the_same_creator_uses_the_quota_up() {
        let mut world = ready_under(1);
        world.asked = vec![elsewhere("b1", creator())];

        let calls = world.tick().await;

        assert_eq!(calls.started, []);
        assert_eq!(calls.needs_human(), None);
    }

    #[tokio::test]
    async fn starts_a_run_whatever_the_workspaces_of_another_user_run() {
        let mut world = ready_under(1);
        world.asked = vec![elsewhere("b1", Uuid::from_u128(0xc2))];

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 1);
    }

    #[tokio::test]
    async fn counts_no_run_that_ended() {
        let mut world = ready_under(1);
        world.asked = vec![over(elsewhere("b1", creator()), None)];

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 1);
    }

    #[tokio::test]
    async fn counts_a_run_no_runner_has_claimed() {
        let mut world = ready_under(1);
        world.asked = vec![FiledRun {
            started_at: None,
            ..elsewhere("b1", creator())
        }];

        let calls = world.tick().await;

        assert_eq!(calls.started, []);
    }

    #[tokio::test]
    async fn lets_the_creators_exception_win_over_the_instance() {
        for (instance, exception, started) in [(1, 2, 1), (10, 1, 0)] {
            let mut world = ready_under(instance);
            world.workspace().quota.concurrent_runs = NonZeroU32::new(exception);
            world.asked = vec![elsewhere("b1", creator())];

            let calls = world.tick().await;

            assert_eq!(calls.started.len(), started, "{exception} over {instance}");
        }
    }

    #[tokio::test]
    async fn counts_the_runs_started_in_the_same_pass() {
        let world = ready_under(2)
            .with(observed(2, TicketState::Ready))
            .with(observed(3, TicketState::Ready));

        let calls = world.tick().await;

        assert_eq!(calls.started.len(), 2);
    }

    #[tokio::test]
    async fn counts_the_reviews_started_in_the_same_pass() {
        let review = |issue| {
            with_pull_request(
                observed(issue, TicketState::Review),
                pull_request(CiStatus::Green),
            )
        };
        let mut world = World::new().with(review(1)).with(review(2));
        world.config.quotas.concurrent_runs = NonZeroU32::MIN;

        let calls = world.tick().await;

        assert_eq!(calls.started_one().role, Role::Reviewer);
    }

    #[tokio::test]
    async fn leaves_a_queued_ticket_in_the_queue_over_the_quota() {
        let mut world = World::new().with(observed(1, TicketState::Queued));
        world.config.quotas.concurrent_runs = NonZeroU32::MIN;
        world.asked = vec![elsewhere("b1", creator())];

        let calls = world.tick().await;

        assert_eq!((calls.labels, calls.started), (vec![], vec![]));
    }

    /// Run `a1` of a ticket in `running`, over after it was asked to stop for its time.
    fn stopped_past_its_time(end: Option<RunEnd>) -> World {
        let mut world = World::new()
            .with(observed(1, TicketState::Running))
            .runs([run("a1", Role::Author, 1, end)]);
        let ended = over(going(&RunId("a1".into()), &world.manifests), None);
        world.asked = vec![FiledRun {
            stopping: Some(Stopping::TimedOut),
            ..ended
        }];
        world
    }

    #[tokio::test]
    async fn records_that_a_run_it_stopped_went_past_its_time() {
        for end in [Some(RunEnd::Cancelled), None] {
            let world = stopped_past_its_time(end.clone());

            let calls = world.tick().await;

            let ends: Vec<_> = calls.ended().iter().map(|e| e.end.as_str()).collect();
            assert_eq!(ends, ["timed_out"], "{end:?}");
            assert!(calls.saved[0].ended_at.is_some(), "{end:?}");
        }
    }

    #[tokio::test]
    async fn keeps_the_outcome_of_a_run_that_finished_as_it_was_stopped() {
        let world = stopped_past_its_time(Some(authored(AuthorOutcome::NothingToDo {
            reason: "already there".into(),
        })));

        let calls = world.tick().await;

        assert_eq!(calls.saved, []);
        assert_eq!(calls.ended()[0].end, "finished");
    }

    #[tokio::test]
    async fn leaves_the_ticket_while_the_time_out_cannot_be_recorded() {
        let mut world = stopped_past_its_time(Some(RunEnd::Cancelled));
        world.manifests_unwritable = true;

        let calls = world.tick().await;

        assert_eq!((calls.started, calls.forgotten), (vec![], vec![]));
    }

    #[tokio::test]
    async fn tells_the_author_why_its_last_run_was_stopped() {
        let world = World::new()
            .with(observed(1, TicketState::Running))
            .runs([run("a1", Role::Author, 1, RunEnd::TimedOut)]);

        let calls = world.tick().await;

        let input = format!("{:?}", calls.started_one().input);
        assert!(input.contains("longest a run may last"), "{input}");
    }

    #[tokio::test]
    async fn hands_over_a_ticket_whose_runs_keep_going_past_their_time() {
        for (state, role) in [
            (TicketState::SpecCheck, Role::SpecCheck),
            (TicketState::Running, Role::Author),
            (TicketState::Review, Role::Reviewer),
        ] {
            let ids = ["t1", "t2", "t3"];
            let runs = ids.map(|id| run(id, role, 30, RunEnd::TimedOut));
            let ticket = with_pull_request(observed(1, state), pull_request(CiStatus::Green));
            let world = World::new().with(ticket).runs(runs);

            let calls = world.tick().await;

            assert_eq!(calls.label(), Some(TicketState::NeedsHuman), "{state}");
            assert_eq!(calls.started, [], "{state}");
        }
    }
}
