//! The full cycle as a person and fournil play it on both sandboxes. It waits, failing fast
//! when a wait gives up, and records what the verdict needs beyond the event log; it asserts
//! nothing else.

use std::future::Future;
use std::num::NonZeroU32;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use domain::event::Ticket;
use domain::run::Usd;
use jiff::Timestamp;
use serde::{Deserialize, Serialize};

use crate::config::{self, Repository};
use crate::fournil::Fournil;
use crate::github::Github;
use crate::gitlab::Gitlab;
use crate::log::Log;
use crate::sandbox::{ForgeSection, IssueView, Pull, PullState, Sandbox, wait_until};

/// A ticket's way from `queued` to a merged pull request, or a release's to its pull request.
const TICKET_DEADLINE: Duration = Duration::from_mins(45);
/// An issue closing, or a merged release pull request becoming a release.
const STEP_DEADLINE: Duration = Duration::from_mins(20);
/// The runs of a ticket handed to a person recording their end.
const RUNS_DEADLINE: Duration = Duration::from_mins(5);
/// What the full cycle may spend, every ticket and release at its cap.
pub const DAILY_BUDGET: f64 = 7.0;

const TICKET_A: &str = include_str!("../tickets/full-cycle-a.md");
const TICKET_B: &str = include_str!("../tickets/full-cycle-b.md");
const TICKET_C: &str = include_str!("../tickets/full-cycle-c.md");
const TICKET_D: &str = include_str!("../tickets/full-cycle-d.md");

/// The four tickets, as the events name them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tickets {
    pub a: Ticket,
    pub b: Ticket,
    pub c: Ticket,
    pub d: Ticket,
}

impl Tickets {
    pub fn all(&self) -> [(&'static str, &Ticket); 4] {
        [
            ("A", &self.a),
            ("B", &self.b),
            ("C", &self.c),
            ("D", &self.d),
        ]
    }
}

/// A release as the person saw it on the forge.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseSeen {
    pub forge: String,
    pub repository: String,
    pub version: String,
    pub pull_request: Option<String>,
    /// The release pull request's body when the person merged it.
    pub body_at_merge: Option<String>,
    /// The note of the published release.
    pub published: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub name: String,
    pub started: Timestamp,
    /// `None` when the story stopped before the step was over.
    pub ended: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Stop {
    pub clean: bool,
    pub seconds: f64,
}

/// What the story saw on the forges and of fournil's process, which the event log does not
/// hold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observations {
    pub tickets: Tickets,
    /// `0.N.0`, the first milestone on both sandboxes.
    pub first: String,
    /// `0.N.1`, the second milestone of the GitHub sandbox.
    pub second: String,
    pub started: Timestamp,
    pub ended: Option<Timestamp>,
    /// When the forge merged A's pull request.
    pub a_merged_at: Option<Timestamp>,
    /// Whether C's pull request was open and unmerged once C needed a human.
    pub c_pull_open: Option<bool>,
    /// When the person asked the GitHub sandbox to close its first milestone.
    pub first_closed_at: Option<Timestamp>,
    pub releases: Vec<ReleaseSeen>,
    pub steps: Vec<Step>,
    pub stop: Option<Stop>,
    /// Why the story stopped before its end.
    pub aborted: Option<String>,
}

impl Observations {
    pub fn release(&self, forge: &str, version: &str) -> Option<&ReleaseSeen> {
        self.releases
            .iter()
            .find(|r| r.forge == forge && r.version == version)
    }
}

struct Issues {
    a: u64,
    b: u64,
    c: u64,
    d: u64,
}

struct Milestones {
    hub_first: u64,
    hub_second: u64,
}

pub struct Story {
    github: Arc<Github>,
    gitlab: Arc<Gitlab>,
    hub: ForgeSection,
    lab: ForgeSection,
    fournil: Fournil,
    issues: Issues,
    tickets: Tickets,
    milestones: Milestones,
    first: String,
    second: String,
    seen: Mutex<Observations>,
}

impl Story {
    /// Opens the milestones and the issues as a person, starts fournil on both sandboxes, then
    /// marks the four tickets ready.
    pub async fn set_up(
        github: Arc<Github>,
        gitlab: Arc<Gitlab>,
        dir: &Path,
        secrets: &Path,
        (suffix, minor): (String, i64),
    ) -> Self {
        let hub = github.forge(secrets);
        let lab = gitlab.forge(secrets);
        let first = format!("0.{minor}.0");
        let second = format!("0.{minor}.1");
        let (hub_first, hub_second, lab_first) = tokio::join!(
            github.create_milestone(&first),
            github.create_milestone(&second),
            gitlab.create_milestone(&first),
        );
        let body = |text: &str| text.replace("{suffix}", &suffix);
        let title = |text: &str| format!("{text} ({suffix})");
        let texts = [
            (title("Set the e2e marker"), body(TICKET_A)),
            (title("Add the package keywords"), body(TICKET_C)),
            (title("E2E_MARKER can be reassigned"), body(TICKET_D)),
        ];
        let (a, c, d) = tokio::join!(
            github.create_issue(&texts[0].0, &texts[0].1, hub_first),
            github.create_issue(&texts[1].0, &texts[1].1, hub_first),
            github.create_issue(&texts[2].0, &texts[2].1, hub_second),
        );
        let b = gitlab
            .create_issue(
                &title("Set the e2e marker"),
                &body(TICKET_B).replace("{depends_on}", &github.issue_url(a)),
                lab_first,
            )
            .await;
        let config = config::operator(
            dir.join("state"),
            &[&hub, &lab],
            config::project(
                vec![
                    Repository {
                        auto_merge: true,
                        auto_release: false,
                        concurrency: NonZeroU32::new(2).unwrap(),
                    }
                    .on(&hub),
                    Repository {
                        auto_merge: true,
                        auto_release: true,
                        concurrency: NonZeroU32::MIN,
                    }
                    .on(&lab),
                ],
                true,
            ),
            Usd(DAILY_BUDGET),
        );
        let fournil = Fournil::start(dir, &config);
        let tickets = Tickets {
            a: hub.ticket(a),
            b: lab.ticket(b),
            c: hub.ticket(c),
            d: hub.ticket(d),
        };
        let seen = Observations {
            tickets: tickets.clone(),
            first: first.clone(),
            second: second.clone(),
            started: Timestamp::now(),
            ended: None,
            a_merged_at: None,
            c_pull_open: None,
            first_closed_at: None,
            releases: Vec::new(),
            steps: Vec::new(),
            stop: None,
            aborted: None,
        };
        tokio::join!(
            github.add_label(a, "fournil::ready"),
            gitlab.add_label(b, "fournil::ready"),
            github.add_label(c, "fournil::ready"),
            github.add_label(d, "fournil::ready"),
        );
        Self {
            github,
            gitlab,
            hub,
            lab,
            fournil,
            issues: Issues { a, b, c, d },
            tickets,
            milestones: Milestones {
                hub_first,
                hub_second,
            },
            first,
            second,
            seen: Mutex::new(seen),
        }
    }

    pub fn log(&self) -> Log {
        self.fournil.log()
    }

    pub fn state_dir(&self) -> &Path {
        self.fournil.state_dir()
    }

    /// The two sandboxes' stories, side by side: the first wait that gives up stops both.
    pub async fn play(&self) {
        tokio::join!(self.github_side(), self.gitlab_side());
    }

    /// Stops fournil, then hands over what the story saw, with why it stopped early, if it did.
    pub async fn end(&self, aborted: Option<String>) -> Observations {
        let asked = tokio::time::Instant::now();
        let stopped = self.fournil.stop().await;
        self.record(|seen| {
            seen.stop = Some(Stop {
                clean: stopped.is_some_and(|s| s.success()),
                seconds: asked.elapsed().as_secs_f64(),
            });
            seen.aborted = aborted;
            seen.ended = Some(Timestamp::now());
        });
        self.seen
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn record(&self, change: impl FnOnce(&mut Observations)) {
        change(&mut self.seen.lock().unwrap_or_else(PoisonError::into_inner));
    }

    async fn step<T>(&self, name: &str, work: impl Future<Output = T>) -> T {
        let index = {
            let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
            seen.steps.push(Step {
                name: name.to_owned(),
                started: Timestamp::now(),
                ended: None,
            });
            seen.steps.len() - 1
        };
        let value = work.await;
        self.record(|seen| seen.steps[index].ended = Some(Timestamp::now()));
        value
    }

    /// Fails the story when fournil died, its runs keep crashing, or a milestone is stuck.
    async fn healthy(&self) -> Log {
        self.fournil.assert_running().await;
        let log = self.fournil.log();
        let crashes = log.crashes();
        assert!(crashes.len() < 2, "the runs keep crashing: {crashes:#?}");
        let stuck = log.stuck();
        assert!(stuck.is_empty(), "a milestone is stuck: {stuck:?}");
        log
    }

    /// Fails the story when the ticket waits on a question nobody will answer.
    async fn ticket(&self, sandbox: &impl Sandbox, issue: u64, id: &Ticket) -> IssueView {
        let log = self.healthy().await;
        let view = sandbox.issue(issue).await;
        assert_ne!(
            view.state(),
            Some("waiting-user"),
            "{id:?} asks: {:?}",
            log.questions(id)
        );
        view
    }

    /// Fails the story when the ticket asks a question or was handed to a person.
    async fn going(&self, sandbox: &impl Sandbox, issue: u64, id: &Ticket) -> IssueView {
        let view = self.ticket(sandbox, issue, id).await;
        assert_ne!(
            view.state(),
            Some("needs-human"),
            "{id:?} needs a human: {:?}",
            self.fournil.log().escalations(id)
        );
        view
    }

    /// The ticket's merged pull request. A pull request fournil's auto-merge cannot merge
    /// under the repository's rules waits for a person, whom the story stands for.
    async fn merged(&self, sandbox: &impl Sandbox, issue: u64, id: &Ticket) -> Pull {
        let branch = &format!("fournil/{issue}");
        wait_until(
            &format!("the pull request of {id:?} to merge"),
            TICKET_DEADLINE,
            || async move {
                let view = self.going(sandbox, issue, id).await;
                let pull = sandbox.pull_request(branch).await?;
                if pull.state == PullState::Merged {
                    return Some(pull);
                }
                if view.state() == Some("awaiting-merge") {
                    sandbox.try_merge(pull.number).await;
                }
                None
            },
        )
        .await
    }

    async fn closed(&self, sandbox: &impl Sandbox, issue: u64, id: &Ticket) {
        wait_until(
            &format!("the issue of {id:?} to close"),
            STEP_DEADLINE,
            || async move { (!self.going(sandbox, issue, id).await.open).then_some(()) },
        )
        .await;
    }

    async fn github_side(&self) {
        let github = &*self.github;
        tokio::join!(self.a(), self.c());
        self.record(|seen| seen.first_closed_at = Some(Timestamp::now()));
        github.close_milestone(self.milestones.hub_first).await;
        tokio::join!(self.release(github, &self.hub, &self.first), async {
            self.d().await;
            github.close_milestone(self.milestones.hub_second).await;
            self.release(github, &self.hub, &self.second).await;
        });
    }

    async fn gitlab_side(&self) {
        let gitlab = &*self.gitlab;
        let b = &self.tickets.b;
        let issue = self.issues.b;
        self.step("B waits for A", async {
            wait_until("A to merge", TICKET_DEADLINE, || async move {
                self.going(gitlab, issue, b).await;
                self.seen
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .a_merged_at
                    .map(|_| ())
            })
            .await;
        })
        .await;
        self.step("B merges", async {
            self.merged(gitlab, issue, b).await;
            self.closed(gitlab, issue, b).await;
        })
        .await;
        self.release(gitlab, &self.lab, &self.first).await;
    }

    async fn a(&self) {
        let github = &*self.github;
        let a = &self.tickets.a;
        let issue = self.issues.a;
        self.step("A merges", async {
            let pull = self.merged(github, issue, a).await;
            self.record(|seen| {
                seen.a_merged_at = Some(pull.merged_at.unwrap_or_else(Timestamp::now));
            });
            self.closed(github, issue, a).await;
        })
        .await;
    }

    /// C touches a sensitive path: past review, it waits for a person, who turns it down once
    /// its runs have ended.
    async fn c(&self) {
        let github = &*self.github;
        let c = &self.tickets.c;
        let issue = self.issues.c;
        self.step("C needs a human", async {
            wait_until("C to need a human", TICKET_DEADLINE, || async move {
                let view = self.ticket(github, issue, c).await;
                (view.state() == Some("needs-human")).then_some(())
            })
            .await;
        })
        .await;
        let pull = github.pull_request(&format!("fournil/{issue}")).await;
        self.record(|seen| {
            seen.c_pull_open = Some(pull.as_ref().is_some_and(|p| p.state == PullState::Open));
        });
        self.step("C's runs end", async {
            wait_until("every run of C to end", RUNS_DEADLINE, || async move {
                let log = self.fournil.log();
                let ended: Vec<_> = log
                    .runs_ended()
                    .into_iter()
                    .map(|r| r.data.run_id.clone())
                    .collect();
                log.runs_started(c)
                    .iter()
                    .all(|r| ended.contains(&r.data.run_id))
                    .then_some(())
            })
            .await;
        })
        .await;
        if let Some(pull) = pull.filter(|p| p.state == PullState::Open) {
            github.close_pull(pull.number).await;
        }
        github.close_issue_not_planned(issue).await;
        github.remove_labels(issue).await;
    }

    /// D waits in `blocked` until the first milestone closes, then merges.
    async fn d(&self) {
        let github = &*self.github;
        let d = &self.tickets.d;
        let issue = self.issues.d;
        self.step("D merges", async {
            self.merged(github, issue, d).await;
            self.closed(github, issue, d).await;
        })
        .await;
    }

    /// fournil opens the release pull request of `version`; the person merges it as soon as
    /// the forge lets them, and fournil tags and publishes the release.
    async fn release(&self, sandbox: &impl Sandbox, forge: &ForgeSection, version: &str) {
        let name = format!("{} {version}", forge.id);
        self.record(|seen| {
            seen.releases.push(ReleaseSeen {
                forge: forge.id.0.clone(),
                repository: forge.path.clone(),
                version: version.to_owned(),
                pull_request: None,
                body_at_merge: None,
                published: None,
            });
        });
        let update = |change: &dyn Fn(&mut ReleaseSeen)| {
            self.record(|seen| {
                if let Some(release) = seen
                    .releases
                    .iter_mut()
                    .find(|r| r.forge == forge.id.0 && r.version == version)
                {
                    change(release);
                }
            });
        };
        let branch = &format!("fournil/release-{version}");
        let pull = self
            .step(&format!("release pull request {name}"), async {
                wait_until(
                    &format!("the release pull request of {name}"),
                    TICKET_DEADLINE,
                    || async move {
                        self.healthy().await;
                        sandbox.pull_request(branch).await
                    },
                )
                .await
            })
            .await;
        update(&|r| r.pull_request = Some(pull.url.clone()));
        let tag = &format!("v{version}");
        let note = self
            .step(&format!("release {name}"), async {
                let body = wait_until(
                    &format!("the release pull request of {name} to merge"),
                    TICKET_DEADLINE,
                    || async move {
                        self.healthy().await;
                        let pull = sandbox.pull_request(branch).await?;
                        sandbox.try_merge(pull.number).await.then_some(pull.body)
                    },
                )
                .await;
                update(&|r| r.body_at_merge = Some(body.clone()));
                wait_until(
                    &format!("the release of {name}"),
                    STEP_DEADLINE,
                    || async move {
                        self.healthy().await;
                        sandbox.release(tag).await
                    },
                )
                .await
            })
            .await;
        update(&|r| r.published = Some(note.clone()));
    }
}
