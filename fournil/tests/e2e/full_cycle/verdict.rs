//! The judgement of a full cycle from its event log and what the story saw. A failure is
//! about what fournil controls and fails the test; a warning is about what the model decides
//! and only goes in the report.

use domain::event::{EventId, Ticket};

use super::story::{Observations, ReleaseSeen};
use crate::log::Log;

/// The most a full cycle may cost: four tickets and three releases at one dollar each.
pub const COST_CAP: f64 = 7.0;
/// How long fournil has to stop once sent `SIGTERM`.
const STOP_SECONDS: f64 = 60.0;
/// What the release pull request says when the releaser's note was set aside.
pub const SET_ASIDE: &str = "The releaser's note was set aside";

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    pub failures: Vec<String>,
    pub warnings: Vec<String>,
}

impl Verdict {
    fn fail(&mut self, failure: impl Into<String>) {
        self.failures.push(failure.into());
    }

    fn warn(&mut self, warning: impl Into<String>) {
        self.warnings.push(warning.into());
    }

    fn check(&mut self, holds: bool, failure: impl FnOnce() -> String) {
        if !holds {
            self.fail(failure());
        }
    }
}

pub fn judge(log: &Log, seen: &Observations) -> Verdict {
    let mut verdict = Verdict::default();
    if let Some(reason) = &seen.aborted {
        verdict.fail(format!("the story stopped before its end: {reason}"));
    }
    tickets(log, seen, &mut verdict);
    broker(log, seen, &mut verdict);
    releases(log, seen, &mut verdict);
    runs(log, seen, &mut verdict);
    verdict.check(
        seen.stop
            .as_ref()
            .is_some_and(|s| s.clean && s.seconds < STOP_SECONDS),
        || {
            format!(
                "fournil did not stop cleanly within {STOP_SECONDS}s: {:?}",
                seen.stop
            )
        },
    );
    verdict
}

/// The URL of the ticket's last pull request, as the release notes cite it.
fn pull_url<'a>(log: &'a Log, ticket: &Ticket) -> Option<&'a str> {
    log.pull_request(ticket).map(|p| p.url.as_str())
}

fn tickets(log: &Log, seen: &Observations, verdict: &mut Verdict) {
    let t = &seen.tickets;
    match log.pull_request(&t.a) {
        Some(pull) => verdict.check(
            log.verdicts(&t.a)
                .iter()
                .any(|v| v.data.pull_request == pull.pull_request),
            || format!("no verdict was posted on A's pull request {}", pull.url),
        ),
        None => verdict.fail("A opened no pull request"),
    }
    verdict.check(
        log.escalations(&t.c)
            .iter()
            .any(|e| e.data.reason.contains("pyproject.toml")),
        || {
            format!(
                "C was not handed to a person for pyproject.toml: {:?}",
                log.escalations(&t.c)
            )
        },
    );
    verdict.check(seen.c_pull_open == Some(true), || {
        "C's pull request was not left open and unmerged".to_owned()
    });
    let stuck = log.stuck();
    verdict.check(stuck.is_empty(), || {
        format!("a milestone was reported stuck: {stuck:?}")
    });
    let Some(a_merged) = seen.a_merged_at else {
        verdict.fail("A never merged: B's wait on it cannot be checked");
        return;
    };
    let early = |ticket: &Ticket, to: &str| {
        log.moves(ticket)
            .into_iter()
            .filter(|m| m.data.to.as_deref() == Some(to) && m.time < a_merged)
            .count()
    };
    verdict.check(early(&t.b, "queued") == 0, || {
        "B was queued before A merged".to_owned()
    });
    let first_author = log
        .runs_started(&t.b)
        .into_iter()
        .find(|r| r.data.role == "author");
    verdict.check(
        first_author.as_ref().is_some_and(|r| r.time > a_merged),
        || {
            format!(
                "B's first author run did not start after A merged at {a_merged}: {first_author:?}"
            )
        },
    );
    match seen.first_closed_at {
        Some(closed) => {
            let early: Vec<_> = log
                .moves(&t.d)
                .into_iter()
                .filter(|m| m.data.from == "blocked" && m.time < closed)
                .collect();
            verdict.check(early.is_empty(), || {
                format!(
                    "D left blocked before the milestone {} closed: {early:?}",
                    seen.first
                )
            });
        }
        None => verdict.fail(format!("the milestone {} was never closed", seen.first)),
    }
}

fn broker(log: &Log, seen: &Observations, verdict: &mut Verdict) {
    let t = &seen.tickets;
    let posted: Vec<EventId> = log.messages_posted(&t.a).iter().map(|m| m.id).collect();
    if posted.is_empty() {
        verdict.warn("A posted no message through the broker");
    }
    let read = |ticket: &Ticket| {
        log.messages_read(ticket)
            .iter()
            .any(|r| r.data.message_ids.iter().any(|id| posted.contains(id)))
    };
    if !read(&t.c) {
        verdict.warn("C did not read A's message");
    }
    verdict.check(!read(&t.b), || {
        "B was handed A's message, although A had left the broker once merged".to_owned()
    });
}

/// Whether the note links the pull request `url`, as `text (url)` or among several links.
fn cites(note: &str, url: &str) -> bool {
    [")", ","]
        .iter()
        .any(|end| note.contains(&format!("{url}{end}")))
}

/// The title of the section whose line links `url`.
fn section_of<'a>(note: &'a str, url: &str) -> Option<&'a str> {
    let mut section = None;
    for line in note.lines() {
        if let Some(title) = line.strip_prefix("## ") {
            section = Some(title.trim());
        } else if cites(line, url) {
            return section;
        }
    }
    None
}

fn releases(log: &Log, seen: &Observations, verdict: &mut Verdict) {
    let tickets = &seen.tickets;
    let expected = [
        (&tickets.a.forge, &seen.first),
        (&tickets.d.forge, &seen.second),
        (&tickets.b.forge, &seen.first),
    ];
    for (forge, version) in expected {
        let name = format!("{forge} {version}");
        let Some(release) = seen.release(forge, version) else {
            verdict.fail(format!("the release {name} was never reached"));
            continue;
        };
        published_as_merged(release, &name, verdict);
        if release
            .body_at_merge
            .as_deref()
            .is_some_and(|b| b.contains(SET_ASIDE))
        {
            verdict.warn(format!(
                "the note of {name} fell back to the pull request titles"
            ));
        }
    }
    let note = |forge: &str, version: &str| {
        seen.release(forge, version)
            .and_then(|r| r.published.clone())
            .unwrap_or_default()
    };
    let (a_url, b_url, c_url, d_url) = (
        pull_url(log, &tickets.a).unwrap_or("A's pull request"),
        pull_url(log, &tickets.b).unwrap_or("B's merge request"),
        pull_url(log, &tickets.c).unwrap_or("C's pull request"),
        pull_url(log, &tickets.d).unwrap_or("D's pull request"),
    );
    let first = note(&tickets.a.forge, &seen.first);
    verdict.check(cites(&first, a_url) && !cites(&first, c_url), || {
        format!(
            "the note of {} {} does not cite {a_url} alone of A and C:\n{first}",
            tickets.a.forge, seen.first
        )
    });
    let second = note(&tickets.d.forge, &seen.second);
    verdict.check(cites(&second, d_url) && !cites(&second, a_url), || {
        format!(
            "the note of {} {} does not cite {d_url} without {a_url}:\n{second}",
            tickets.d.forge, seen.second
        )
    });
    if cites(&second, d_url) && section_of(&second, d_url) != Some("Fixes") {
        verdict.warn(format!(
            "D's line of {} {} is not under Fixes",
            tickets.d.forge, seen.second
        ));
    }
    let lab = note(&tickets.b.forge, &seen.first);
    verdict.check(cites(&lab, b_url), || {
        format!(
            "the note of {} {} does not cite {b_url}:\n{lab}",
            tickets.b.forge, seen.first
        )
    });
    let published = log.releases_published();
    let at = |version: &str| {
        published
            .iter()
            .find(|r| r.data.repository.forge == tickets.a.forge && r.data.version == version)
            .map(|r| r.time)
    };
    verdict.check(
        matches!((at(&seen.first), at(&seen.second)), (Some(first), Some(second)) if first < second),
        || format!("v{} was not published before v{}", seen.first, seen.second),
    );
}

fn published_as_merged(release: &ReleaseSeen, name: &str, verdict: &mut Verdict) {
    let merged = release
        .body_at_merge
        .as_deref()
        .and_then(publisher::notes::extract);
    match (merged, &release.published) {
        (Some(merged), Some(published)) => verdict.check(merged.trim() == published.trim(), || {
            format!(
                "the release {name} was published with a note other than the one merged:\n\
                 merged:\n{merged}\npublished:\n{published}"
            )
        }),
        (None, _) => verdict.fail(format!(
            "the release pull request of {name} was not merged with its note"
        )),
        (_, None) => verdict.fail(format!("the release {name} was not published")),
    }
}

/// A new attempt starts with an author run that follows nothing, or follows one that ended
/// with commits, a failure or a crash.
pub fn attempts(log: &Log, ticket: &Ticket) -> usize {
    let mut runs: Vec<_> = log
        .runs_ended()
        .into_iter()
        .filter(|r| {
            r.data.role == "author"
                && r.data.issue == Some(ticket.issue)
                && r.data.repository.forge == ticket.forge
                && r.data.repository.repository == ticket.repository
        })
        .collect();
    runs.sort_by_key(|r| r.data.started_at);
    let mut count = 0;
    let mut previous_ended_one = true;
    for run in runs {
        if previous_ended_one {
            count += 1;
        }
        previous_ended_one = run.data.end == "crashed"
            || matches!(
                run.data.outcome.as_deref(),
                Some("done" | "failed" | "flaky")
            );
    }
    count
}

fn runs(log: &Log, seen: &Observations, verdict: &mut Verdict) {
    let ended = log.runs_ended();
    for id in log.run_ids() {
        verdict.check(ended.iter().any(|r| r.data.run_id == id), || {
            format!("the run {id} has no run.ended")
        });
    }
    for release in &seen.releases {
        verdict.check(
            ended.iter().any(|r| {
                r.data.role == "releaser"
                    && r.data.issue.is_none()
                    && r.data.milestone.as_deref() == Some(&release.version)
                    && r.data.repository.forge == release.forge
                    && r.data.repository.repository == release.repository
            }),
            || {
                format!(
                    "the release {} {} has no releaser run.ended",
                    release.forge, release.version
                )
            },
        );
    }
    for run in &ended {
        verdict.check(
            !matches!(run.data.end.as_str(), "finished" | "budget_spent") || run.data.cost_complete,
            || {
                format!(
                    "the run {} ended {} with an incomplete cost",
                    run.data.run_id, run.data.end
                )
            },
        );
    }
    let crashed = ended.iter().filter(|r| r.data.end == "crashed").count();
    verdict.check(crashed < 2, || format!("{crashed} runs crashed"));
    let cost: f64 = ended.iter().map(|r| r.data.cost_usd).sum();
    verdict.check(cost <= COST_CAP, || {
        format!("the cycle cost ${cost:.2}, above ${COST_CAP:.2}")
    });
    for (name, ticket) in seen.tickets.all() {
        let attempts = attempts(log, ticket);
        if attempts > 1 {
            verdict.warn(format!("{name} took {attempts} attempts"));
        }
    }
}
