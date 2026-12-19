//! Reads the forge and turns what it finds into observations.

use std::collections::{BTreeMap, BTreeSet};

use domain::config::{OperatorConfig, RepositoryConfig};
use domain::event::{Cause, NewEvent, Source, TicketObserved, ticket_version};
use domain::observation::{Dependency, RepositoryObservation, Snapshot, TicketObservation};
use domain::ports::PortError;
use domain::ports::event_log::EventLog;
use domain::ports::forge::{ChangeRequests, Tickets};
use domain::repo::{ForgeId, RepoRef};
use domain::ticket::{DependencyStatus, Issue, Milestone, TicketId, TicketState};
use tracing::{debug, warn};

/// Reads every managed repository of every project, and never decides anything.
pub struct Puller<F, L> {
    forge: F,
    events: L,
    repositories: Vec<RepoRef>,
    last_seen: BTreeMap<TicketId, TicketState>,
}

struct RepositoryRead {
    repo: RepoRef,
    issues: Vec<Issue>,
    milestones: Vec<Milestone>,
}

impl<F: Tickets + ChangeRequests, L: EventLog> Puller<F, L> {
    #[must_use]
    pub fn new(forge: F, events: L, config: &OperatorConfig) -> Self {
        let repositories = config
            .projects
            .iter()
            .flat_map(|p| &p.repositories)
            .map(RepositoryConfig::repo)
            .collect();
        Self {
            forge,
            events,
            repositories,
            last_seen: BTreeMap::new(),
        }
    }

    /// One pass over the forges. A repository or a ticket that cannot be read is reported as
    /// such, never as gone.
    pub async fn pull(&mut self, now: jiff::Timestamp) -> Snapshot {
        let (read, unreachable) = self.read_repositories().await;
        let tracked: BTreeMap<_, _> = read
            .iter()
            .flat_map(|r| &r.issues)
            .map(|i| (i.ticket.clone(), i.milestone.clone()))
            .collect();

        let mut repositories = Vec::with_capacity(read.len());
        for RepositoryRead {
            repo,
            issues,
            milestones,
        } in read
        {
            let mut tickets = Vec::with_capacity(issues.len());
            let mut unreadable = Vec::new();
            for issue in issues {
                let ticket = issue.ticket.clone();
                match self.observe(issue, &tracked).await {
                    Ok(observation) => tickets.push(observation),
                    Err(error) => {
                        warn!(%ticket, %error, "cannot read the ticket, it waits for the next pass");
                        unreadable.push(ticket);
                    }
                }
            }
            repositories.push(RepositoryObservation {
                repo,
                milestones,
                tickets,
                unreadable,
            });
        }

        let snapshot = Snapshot {
            taken_at: now,
            cause: Cause::start(),
            repositories,
            unreachable,
        };
        self.record(&snapshot).await;
        snapshot
    }

    async fn read_repositories(&self) -> (Vec<RepositoryRead>, Vec<RepoRef>) {
        let mut read = Vec::with_capacity(self.repositories.len());
        let mut unreachable = Vec::new();
        let mut rate_limited = BTreeSet::<&ForgeId>::new();
        for repo in &self.repositories {
            if rate_limited.contains(&repo.forge) {
                debug!(%repo, "skipped, its forge is rate limiting");
                unreachable.push(repo.clone());
                continue;
            }
            let (issues, milestones) =
                tokio::join!(self.forge.tracked_issues(repo), self.forge.milestones(repo));
            match issues.and_then(|issues| Ok((issues, milestones?))) {
                Ok((issues, milestones)) => {
                    debug!(%repo, issues = issues.len(), milestones = milestones.len(), "read");
                    read.push(RepositoryRead {
                        repo: repo.clone(),
                        issues,
                        milestones,
                    });
                }
                Err(error) => {
                    warn!(%repo, %error, "cannot read the repository");
                    if matches!(error, PortError::RateLimited { .. }) {
                        rate_limited.insert(&repo.forge);
                    }
                    unreachable.push(repo.clone());
                }
            }
        }
        (read, unreachable)
    }

    async fn observe(
        &self,
        issue: Issue,
        tracked: &BTreeMap<TicketId, Option<Milestone>>,
    ) -> Result<TicketObservation, PortError> {
        let mut dependencies = Vec::with_capacity(issue.depends_on.len());
        for target in &issue.depends_on {
            dependencies.push(self.dependency(target, tracked).await?);
        }
        let comments = if issue.state == TicketState::WaitingUser {
            self.forge.comments(&issue.ticket, issue.ready_at).await?
        } else {
            Vec::new()
        };
        let pull_request = if has_pull_request(issue.state) {
            self.forge.pull_request(&issue.ticket).await?
        } else {
            None
        };
        debug!(
            ticket = %issue.ticket,
            state = %issue.state,
            dependencies = dependencies.len(),
            comments = comments.len(),
            pull_request = pull_request.as_ref().map(|p| p.url.as_str()),
            "observed"
        );
        Ok(TicketObservation {
            issue,
            dependencies,
            comments,
            pull_request,
        })
    }

    /// A tracked dependency is open by definition, and its milestone is already known.
    async fn dependency(
        &self,
        target: &TicketId,
        tracked: &BTreeMap<TicketId, Option<Milestone>>,
    ) -> Result<Dependency, PortError> {
        if let Some(milestone) = tracked.get(target) {
            return Ok(Dependency {
                ticket: target.clone(),
                status: DependencyStatus::Open,
                milestone: milestone.clone(),
            });
        }
        let status = self.forge.dependency(target).await?;
        debug!(dependency = %target, ?status, "read");
        Ok(Dependency {
            ticket: target.clone(),
            status,
            milestone: None,
        })
    }

    /// Logs a ticket the first time it is seen in a state, and forgets the tickets gone from
    /// a repository read in full.
    async fn record(&mut self, snapshot: &Snapshot) {
        self.last_seen
            .retain(|ticket, _| !snapshot.observed(&ticket.repo) || snapshot.tracks(ticket));
        for observation in snapshot.tickets() {
            let issue = &observation.issue;
            if self.last_seen.get(&issue.ticket) == Some(&issue.state) {
                continue;
            }
            self.last_seen.insert(issue.ticket.clone(), issue.state);
            let version = ticket_version(snapshot.taken_at, 0);
            let event = NewEvent::new(
                Source::Puller,
                snapshot.taken_at,
                &snapshot.cause,
                TicketObserved::new(&issue.ticket, version, issue.state),
            );
            if let Err(error) = self.events.append(&event).await {
                warn!(ticket = %issue.ticket, %error, "cannot append to the event log");
            }
        }
    }
}

fn has_pull_request(state: TicketState) -> bool {
    matches!(
        state,
        TicketState::Publishing
            | TicketState::Ci
            | TicketState::Review
            | TicketState::Merging
            | TicketState::AwaitingMerge
    )
}

#[cfg(test)]
mod tests {
    use std::future::Future;

    use domain::event::{EventId, EventKind};
    use domain::outcome::Verdict;
    use domain::ports::PortResult;
    use domain::ports::event_log::MockEventLog;
    use domain::ports::forge::{
        CiFailure, CiStatus, PullRequest, PullRequestDraft, PullRequestId, PullRequestState,
    };
    use domain::release::Release;
    use domain::run::{CommitId, GitRemote, RunId};
    use domain::ticket::{Access, Account, Comment, IssueNumber, TicketDraft};
    use mockall::predicate::eq;

    use super::*;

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
    }

    fn shop() -> RepoRef {
        RepoRef::new("github", "acme/shop")
    }

    fn billing() -> RepoRef {
        RepoRef::new("github", "acme/billing")
    }

    fn auth() -> RepoRef {
        RepoRef::new("corp", "platform/auth")
    }

    fn config() -> OperatorConfig {
        serde_json::from_value(serde_json::json!({
            "forges": {
                "github": {"kind": "github", "app_id": 1, "private_key_file": "/k.pem"},
                "corp": {"kind": "gitlab", "url": "https://gitlab.corp.example", "token_file": "/t"},
            },
            "projects": [{
                "name": "shop",
                "repositories": [
                    {"forge": "github", "path": "acme/shop"},
                    {"forge": "github", "path": "acme/billing"},
                    {"forge": "corp", "path": "platform/auth"},
                ],
            }],
            "roles": {
                "spec_check": {"model": "m"},
                "author": {"model": "m"},
                "reviewer": {"model": "m"},
            },
            "budgets": {"per_ticket": 10.0},
            "state_dir": "/var/lib/fournil",
            "database": {"url": "postgres://fournil@localhost/fournil"},
        }))
        .unwrap()
    }

    fn now() -> jiff::Timestamp {
        "2026-12-13T10:00:00Z".parse().unwrap()
    }

    fn ready_at() -> jiff::Timestamp {
        "2026-12-12T10:00:00Z".parse().unwrap()
    }

    fn milestone() -> Milestone {
        Milestone {
            id: 7,
            title: "1.2.0".into(),
            open: true,
            open_issues: 2,
            closed_issues: 0,
        }
    }

    fn ticket(repo: RepoRef, issue: u64) -> TicketId {
        TicketId {
            repo,
            issue: IssueNumber(issue),
        }
    }

    fn issue(repo: RepoRef, number: u64, state: TicketState) -> Issue {
        Issue {
            ticket: ticket(repo, number),
            title: "Add a cart".into(),
            body: String::new(),
            author: Account {
                login: "ada".into(),
                access: Access::Write,
            },
            state,
            ready_by: None,
            ready_at: Some(ready_at()),
            milestone: Some(milestone()),
            depends_on: vec![],
            unresolved_depends_on: vec![],
        }
    }

    fn pull_request(ticket: &TicketId) -> PullRequest {
        PullRequest {
            id: PullRequestId {
                repo: ticket.repo.clone(),
                number: 100,
            },
            url: "https://github.com/acme/shop/pull/100".into(),
            head: CommitId("abc".into()),
            state: PullRequestState::Open,
            ci: CiStatus::Green,
            change_requests: vec![],
            auto_merge: false,
        }
    }

    /// Every repository holds `issues` for its own repository, and no milestone but one.
    fn forge_with(issues: Vec<Issue>) -> MockForge {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().returning(move |repo| {
            let issues: Vec<_> = issues
                .iter()
                .filter(|i| i.ticket.repo == *repo)
                .cloned()
                .collect();
            Box::pin(async move { Ok(issues) })
        });
        forge
            .expect_milestones()
            .returning(|_| Box::pin(async { Ok(vec![milestone()]) }));
        forge
    }

    fn quiet_log() -> MockEventLog {
        let mut events = MockEventLog::new();
        events
            .expect_append()
            .returning(|_| Box::pin(async { Ok(EventId::generate()) }));
        events
    }

    fn unavailable() -> PortError {
        PortError::Transient("connection reset".into())
    }

    #[tokio::test]
    async fn reads_the_issues_and_milestones_of_every_managed_repository() {
        let forge = forge_with(vec![
            issue(shop(), 1, TicketState::Ready),
            issue(auth(), 3, TicketState::Queued),
        ]);
        let mut puller = Puller::new(forge, quiet_log(), &config());

        let snapshot = puller.pull(now()).await;

        let repos: Vec<_> = snapshot
            .repositories
            .iter()
            .map(|r| (r.repo.clone(), r.tickets.len(), r.milestones.len()))
            .collect();
        assert_eq!(repos, [(shop(), 1, 1), (billing(), 0, 1), (auth(), 1, 1)]);
        assert_eq!(snapshot.taken_at, now());
        assert_eq!(snapshot.unreachable, []);
    }

    #[tokio::test]
    async fn reports_a_repository_it_cannot_read_as_unreachable_not_empty() {
        let mut forge = MockForge::new();
        forge.expect_tracked_issues().returning(|repo| {
            let failing = *repo == billing();
            Box::pin(async move {
                if failing {
                    Err(PortError::Transient("connection reset".into()))
                } else {
                    Ok(vec![])
                }
            })
        });
        forge
            .expect_milestones()
            .returning(|_| Box::pin(async { Ok(vec![]) }));
        let mut puller = Puller::new(forge, quiet_log(), &config());

        let snapshot = puller.pull(now()).await;

        assert_eq!(snapshot.unreachable, [billing()]);
        assert!(!snapshot.observed(&billing()));
        assert!(snapshot.observed(&shop()));
    }

    #[tokio::test]
    async fn skips_the_other_repositories_of_a_forge_that_rate_limits() {
        let mut forge = MockForge::new();
        forge
            .expect_tracked_issues()
            .with(eq(shop()))
            .times(1)
            .returning(|_| Box::pin(async { Err(PortError::RateLimited { retry_after: None }) }));
        forge.expect_tracked_issues().with(eq(billing())).never();
        forge
            .expect_tracked_issues()
            .with(eq(auth()))
            .returning(|_| Box::pin(async { Ok(vec![]) }));
        forge
            .expect_milestones()
            .returning(|_| Box::pin(async { Ok(vec![]) }));
        let mut puller = Puller::new(forge, quiet_log(), &config());

        let snapshot = puller.pull(now()).await;

        assert_eq!(snapshot.unreachable, [shop(), billing()]);
        assert!(snapshot.observed(&auth()));
    }

    #[tokio::test]
    async fn takes_a_tracked_dependency_as_open_with_its_milestone_without_asking_the_forge() {
        let mut dependent = issue(shop(), 1, TicketState::Blocked);
        dependent.depends_on = vec![ticket(auth(), 3)];
        let mut forge = forge_with(vec![dependent, issue(auth(), 3, TicketState::Queued)]);
        forge.expect_dependency().never();
        let mut puller = Puller::new(forge, quiet_log(), &config());

        let snapshot = puller.pull(now()).await;

        let observed = snapshot.ticket(&ticket(shop(), 1)).unwrap();
        assert_eq!(
            observed.dependencies,
            [Dependency {
                ticket: ticket(auth(), 3),
                status: DependencyStatus::Open,
                milestone: Some(milestone()),
            }]
        );
    }

    #[tokio::test]
    async fn asks_the_forge_where_an_untracked_dependency_stands() {
        let mut dependent = issue(shop(), 1, TicketState::Blocked);
        dependent.depends_on = vec![ticket(billing(), 9)];
        let mut forge = forge_with(vec![dependent]);
        forge
            .expect_dependency()
            .with(eq(ticket(billing(), 9)))
            .returning(|_| Box::pin(async { Ok(DependencyStatus::Merged) }));
        let mut puller = Puller::new(forge, quiet_log(), &config());

        let snapshot = puller.pull(now()).await;

        let observed = snapshot.ticket(&ticket(shop(), 1)).unwrap();
        assert_eq!(
            observed.dependencies,
            [Dependency {
                ticket: ticket(billing(), 9),
                status: DependencyStatus::Merged,
                milestone: None,
            }]
        );
    }

    #[tokio::test]
    async fn reads_the_comments_since_ready_of_a_ticket_waiting_for_its_user_only() {
        let mut forge = forge_with(vec![
            issue(shop(), 1, TicketState::WaitingUser),
            issue(shop(), 2, TicketState::Running),
        ]);
        let reply = Comment {
            id: 5,
            author: Account {
                login: "ada".into(),
                access: Access::Write,
            },
            body: "In euros.".into(),
            created_at: now(),
        };
        let returned = reply.clone();
        forge
            .expect_comments()
            .with(eq(ticket(shop(), 1)), eq(Some(ready_at())))
            .times(1)
            .returning(move |_, _| {
                let reply = returned.clone();
                Box::pin(async move { Ok(vec![reply]) })
            });
        let mut puller = Puller::new(forge, quiet_log(), &config());

        let snapshot = puller.pull(now()).await;

        let comments = [1, 2].map(|n| {
            snapshot
                .ticket(&ticket(shop(), n))
                .unwrap()
                .comments
                .clone()
        });
        assert_eq!(comments, [vec![reply], vec![]]);
    }

    #[tokio::test]
    async fn reads_the_pull_request_of_a_ticket_past_its_author_only() {
        let states = [
            TicketState::Queued,
            TicketState::Running,
            TicketState::Publishing,
            TicketState::Ci,
            TicketState::Review,
            TicketState::Merging,
            TicketState::AwaitingMerge,
        ];
        let issues = (1..)
            .zip(states)
            .map(|(n, s)| issue(shop(), n, s))
            .collect();
        let mut forge = forge_with(issues);
        forge.expect_pull_request().times(5).returning(|ticket| {
            let pr = pull_request(ticket);
            Box::pin(async move { Ok(Some(pr)) })
        });
        let mut puller = Puller::new(forge, quiet_log(), &config());

        let snapshot = puller.pull(now()).await;

        let with_pull_request: Vec<_> = snapshot
            .tickets()
            .map(|t| t.pull_request.is_some())
            .collect();
        assert_eq!(
            with_pull_request,
            [false, false, true, true, true, true, true]
        );
    }

    #[tokio::test]
    async fn leaves_a_ticket_it_cannot_read_in_full_unreadable() {
        let mut forge = forge_with(vec![
            issue(shop(), 1, TicketState::Ci),
            issue(shop(), 2, TicketState::Ready),
        ]);
        forge
            .expect_pull_request()
            .returning(|_| Box::pin(async { Err(unavailable()) }));
        let mut puller = Puller::new(forge, quiet_log(), &config());

        let snapshot = puller.pull(now()).await;

        let repo = snapshot.repository(&shop()).unwrap();
        assert_eq!(repo.unreadable, [ticket(shop(), 1)]);
        assert!(snapshot.tracks(&ticket(shop(), 1)));
        assert!(snapshot.ticket(&ticket(shop(), 2)).is_some());
    }

    #[tokio::test]
    async fn logs_a_ticket_once_per_state_it_is_seen_in() {
        let mut events = MockEventLog::new();
        events
            .expect_append()
            .withf(|e| {
                e.source == Source::Puller
                    && e.kind
                        == EventKind::from(TicketObserved::new(
                            &ticket(shop(), 1),
                            ticket_version(now(), 0),
                            TicketState::Ready,
                        ))
            })
            .times(1)
            .returning(|_| Box::pin(async { Ok(EventId::generate()) }));
        let forge = forge_with(vec![issue(shop(), 1, TicketState::Ready)]);
        let mut puller = Puller::new(forge, events, &config());
        puller.pull(now()).await;

        let snapshot = puller.pull(now()).await;

        assert!(snapshot.tracks(&ticket(shop(), 1)));
    }
}
