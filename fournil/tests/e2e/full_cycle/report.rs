//! `report.md`: the full cycle told from its event log, what the story saw and the verdict.

use std::collections::BTreeMap;
use std::fmt::Write;

use domain::event::{ReleaseNoteSource, Ticket};
use jiff::Timestamp;

use super::story::Observations;
use super::verdict::{self, COST_CAP, Verdict};
use crate::log::Log;

pub fn render(log: &Log, seen: &Observations, verdict: &Verdict) -> String {
    let mut report = format!("# Full cycle {}\n\n", seen.first);
    let outcome = if verdict.failures.is_empty() {
        "passed".to_owned()
    } else {
        format!("failed, {} checks", verdict.failures.len())
    };
    let _ = writeln!(report, "Started at {}, {outcome}.", seen.started);
    report.push_str("\n## Tickets\n");
    for (name, ticket) in seen.tickets.all() {
        write_ticket(&mut report, log, name, ticket);
    }
    report.push_str("\n## Releases\n");
    write_releases(&mut report, log, seen);
    write_cost(&mut report, log);
    write_durations(&mut report, seen);
    write_list(&mut report, "Warnings", &verdict.warnings);
    write_list(&mut report, "Failures", &verdict.failures);
    report
}

fn write_ticket(report: &mut String, log: &Log, name: &str, ticket: &Ticket) {
    let _ = writeln!(
        report,
        "\n### {name}: {}:{}#{}\n",
        ticket.forge, ticket.repository, ticket.issue
    );
    let moves = log.moves(ticket);
    let mut states: Vec<&str> = moves
        .first()
        .map(|m| m.data.from.as_str())
        .into_iter()
        .collect();
    states.extend(
        moves
            .iter()
            .map(|m| m.data.to.as_deref().unwrap_or("untracked")),
    );
    let _ = writeln!(report, "- States: {}", states.join(" → "));
    let runs: Vec<_> = log
        .runs_ended()
        .into_iter()
        .filter(|r| {
            r.data.issue == Some(ticket.issue)
                && r.data.repository.forge == ticket.forge
                && r.data.repository.repository == ticket.repository
        })
        .collect();
    let cost: f64 = runs.iter().map(|r| r.data.cost_usd).sum();
    let _ = writeln!(
        report,
        "- Attempts: {}, runs: {}, cost: ${cost:.2}",
        verdict::attempts(log, ticket),
        runs.len()
    );
    let pull = log.pull_request(ticket).map_or("none", |p| p.url.as_str());
    let _ = writeln!(report, "- Pull request: {pull}");
}

fn write_releases(report: &mut String, log: &Log, seen: &Observations) {
    let published = log.releases_published();
    for release in &seen.releases {
        let _ = writeln!(report, "\n### {} {}\n", release.forge, release.version);
        let pull = release.pull_request.as_deref().unwrap_or("none");
        let _ = writeln!(report, "- Release pull request: {pull}");
        let url = published
            .iter()
            .find(|r| r.data.repository.forge == release.forge && r.data.version == release.version)
            .map_or("none", |r| r.data.url.as_str());
        let _ = writeln!(report, "- Release: {url}");
        let note = match log.release_note(&release.forge, &release.version) {
            Some(ReleaseNoteSource::Releaser) => "the releaser's, checked".to_owned(),
            Some(ReleaseNoteSource::Titles { reason }) => {
                format!("fell back to the pull request titles: {reason}")
            }
            None => "unknown".to_owned(),
        };
        let _ = writeln!(report, "- Note: {note}");
    }
}

fn write_cost(report: &mut String, log: &Log) {
    let mut by_role: BTreeMap<String, f64> = BTreeMap::new();
    for run in log.runs_ended() {
        *by_role.entry(run.data.role.clone()).or_default() += run.data.cost_usd;
    }
    let total: f64 = by_role.values().sum();
    let _ = writeln!(
        report,
        "\n## Cost\n\n- Total: ${total:.2} of ${COST_CAP:.2}"
    );
    for (role, cost) in by_role {
        let _ = writeln!(report, "- {role}: ${cost:.2}");
    }
}

fn duration(from: Timestamp, to: Option<Timestamp>) -> String {
    to.map_or_else(
        || "unfinished".to_owned(),
        |to| {
            let seconds = to.duration_since(from).as_secs();
            format!("{}m{:02}s", seconds / 60, seconds % 60)
        },
    )
}

fn write_durations(report: &mut String, seen: &Observations) {
    let _ = writeln!(
        report,
        "\n## Durations\n\n- Total: {}",
        duration(seen.started, seen.ended)
    );
    for step in &seen.steps {
        let _ = writeln!(
            report,
            "- {}: {}",
            step.name,
            duration(step.started, step.ended)
        );
    }
}

fn write_list(report: &mut String, title: &str, items: &[String]) {
    let _ = writeln!(report, "\n## {title}\n");
    if items.is_empty() {
        report.push_str("None.\n");
    }
    for item in items {
        let _ = writeln!(report, "- {}", item.replace('\n', "\n  "));
    }
}
