//! Releasing a closed milestone: the releaser makes the release commit and writes the note in
//! a sandbox, a person merges the release pull request, then the merge commit is tagged and
//! the forge release published.

use std::cmp::Ordering;
use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::ports::forge::CiStatus;
use crate::repo::RepoRef;
use crate::run::CommitId;
use crate::ticket::Milestone;

/// A semver version, `MAJOR.MINOR.PATCH` with an optional `-prerelease`: what a milestone's
/// title must be.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Version {
    major: u64,
    minor: u64,
    patch: u64,
    pre: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is not a semver version")]
pub struct NotSemver(pub String);

fn number(part: &str) -> Option<u64> {
    let leading_zero = part.len() > 1 && part.starts_with('0');
    if part.is_empty() || leading_zero || !part.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    part.parse().ok()
}

fn prerelease_identifier(part: &str) -> bool {
    !part.is_empty()
        && part.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && (number(part).is_some() || !part.bytes().all(|b| b.is_ascii_digit()))
}

impl FromStr for Version {
    type Err = NotSemver;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || NotSemver(s.to_owned());
        let (core, pre) = match s.split_once('-') {
            Some((core, pre)) => (core, Some(pre)),
            None => (s, None),
        };
        if pre.is_some_and(|pre| !pre.split('.').all(prerelease_identifier)) {
            return Err(invalid());
        }
        let parts: Vec<_> = core.split('.').map(number).collect();
        let [Some(major), Some(minor), Some(patch)] = parts[..] else {
            return Err(invalid());
        };
        Ok(Self {
            major,
            minor,
            patch,
            pre: pre.map(str::to_owned),
        })
    }
}

impl TryFrom<String> for Version {
    type Error = NotSemver;

    fn try_from(s: String) -> Result<Self, Self::Error> {
        s.parse()
    }
}

impl From<Version> for String {
    fn from(version: Version) -> Self {
        version.to_string()
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre) = &self.pre {
            write!(f, "-{pre}")?;
        }
        Ok(())
    }
}

fn compare_prerelease(a: &str, b: &str) -> Ordering {
    let mut a = a.split('.');
    let mut b = b.split('.');
    loop {
        let order = match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(x), Some(y)) => match (number(x), number(y)) {
                (Some(x), Some(y)) => x.cmp(&y),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => x.cmp(y),
            },
        };
        if order != Ordering::Equal {
            return order;
        }
    }
}

/// Semver precedence: a prerelease comes before its release.
impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_prerelease(a, b),
            })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// One version of one repository: milestones and releases belong to each repository.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Release {
    pub repo: RepoRef,
    pub version: Version,
}

impl Release {
    /// The branch the publisher pushes the release commit to.
    #[must_use]
    pub fn branch(&self) -> String {
        format!("fournil/release-{}", self.version)
    }

    /// The tag of the release, on the merge commit of its pull request.
    #[must_use]
    pub fn tag(&self) -> String {
        format!("v{}", self.version)
    }
}

impl fmt::Display for Release {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.repo, self.version)
    }
}

/// The release pull request of a closed milestone, as the forge reports it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "pull_request",
    content = "merge_commit",
    rename_all = "snake_case"
)]
pub enum ReleasePullRequest {
    Missing,
    Open,
    Merged(CommitId),
    /// Closed without a merge: a person declined the release.
    Closed,
}

/// The sections of a release note, in the order it shows them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SectionKind {
    BreakingChanges,
    Features,
    Fixes,
    Dependencies,
    Other,
}

impl SectionKind {
    pub const ALL: [Self; 5] = [
        Self::BreakingChanges,
        Self::Features,
        Self::Fixes,
        Self::Dependencies,
        Self::Other,
    ];

    #[must_use]
    pub fn title(self) -> &'static str {
        match self {
            Self::BreakingChanges => "Breaking changes",
            Self::Features => "Features",
            Self::Fixes => "Fixes",
            Self::Dependencies => "Dependencies",
            Self::Other => "Other changes",
        }
    }
}

/// One line of a release note, and the pull requests it stands for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteLine {
    pub text: String,
    pub pull_requests: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSection {
    pub section: SectionKind,
    pub lines: Vec<NoteLine>,
}

/// The note the releaser writes. It is published to the outside, so every line cites the pull
/// requests it comes from, and [`ReleaseNote::check`] holds it to the release's pull requests.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ReleaseNote {
    pub sections: Vec<NoteSection>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NoteError {
    #[error("the line `{0}` cites no pull request")]
    Uncited(String),
    #[error("a line is empty, spans several lines or holds an HTML comment")]
    MalformedLine,
    #[error("the note cites #{0}, which is not in the release")]
    Unknown(u64),
    #[error("the note leaves out {}", .0.iter().map(|n| format!("#{n}")).collect::<Vec<_>>().join(", "))]
    Uncovered(Vec<u64>),
}

impl ReleaseNote {
    /// Checks the note against the pull requests of the release: each line is one line of
    /// text citing at least one of them, and each of them is cited.
    ///
    /// # Errors
    ///
    /// The first rule the note breaks.
    pub fn check(&self, pull_requests: &[u64]) -> Result<(), NoteError> {
        let mut uncovered: Vec<u64> = pull_requests.to_vec();
        for line in self.sections.iter().flat_map(|s| &s.lines) {
            let text = line.text.trim();
            if text.is_empty() || text.contains(['\n', '\r']) || text.contains("<!--") {
                return Err(NoteError::MalformedLine);
            }
            if line.pull_requests.is_empty() {
                return Err(NoteError::Uncited(text.to_owned()));
            }
            if let Some(&unknown) = line
                .pull_requests
                .iter()
                .find(|n| !pull_requests.contains(n))
            {
                return Err(NoteError::Unknown(unknown));
            }
            uncovered.retain(|n| !line.pull_requests.contains(n));
        }
        if uncovered.is_empty() {
            Ok(())
        } else {
            Err(NoteError::Uncovered(uncovered))
        }
    }

    /// The lines of each section, sections in their fixed order, empty ones left out.
    #[must_use]
    pub fn by_section(&self) -> Vec<(SectionKind, Vec<&NoteLine>)> {
        SectionKind::ALL
            .into_iter()
            .map(|kind| {
                let lines: Vec<_> = self
                    .sections
                    .iter()
                    .filter(|s| s.section == kind)
                    .flat_map(|s| &s.lines)
                    .collect();
                (kind, lines)
            })
            .filter(|(_, lines)| !lines.is_empty())
            .collect()
    }
}

/// Where the note starts and ends in the body of the release pull request.
pub const NOTE_START: &str = "<!-- fournil:release-note -->";
pub const NOTE_END: &str = "<!-- /fournil:release-note -->";

/// The note between the markers of a release pull request's body, `None` once a person removed
/// them.
#[must_use]
pub fn note_in(body: &str) -> Option<String> {
    let body = body.replace("\r\n", "\n");
    let (_, rest) = body.split_once(NOTE_START)?;
    let (note, _) = rest.split_once(NOTE_END)?;
    Some(format!("{}\n", note.trim()))
}

/// What the forge says about a closed milestone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseView {
    pub open_issues: u32,
    /// Whether the release's tag exists.
    pub tagged: bool,
    pub pull_request: ReleasePullRequest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "stuck", rename_all = "snake_case")]
pub enum Stuck {
    OpenIssues {
        count: u32,
    },
    PullRequestClosed,
    /// The releaser failed, or made no release commit.
    ReleaserFailed {
        reason: String,
    },
}

impl fmt::Display for Stuck {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::OpenIssues { count } => {
                write!(f, "closed with {count} open issue(s): not released")
            }
            Self::PullRequestClosed => f.write_str("the release pull request was closed unmerged"),
            Self::ReleaserFailed { reason } => write!(f, "the release run failed: {reason}"),
        }
    }
}

/// The next step of a closed milestone's release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "step", rename_all = "snake_case")]
pub enum ReleaseStep {
    /// The tag exists: nothing left to do, whatever else the forge says.
    Released,
    /// Left as the person left it, with an event saying why.
    Stuck(Stuck),
    /// Run the releaser in a sandbox, push its commit to the release branch and open the
    /// release pull request with its note.
    Prepare,
    /// The release pull request is open: a person merges it.
    AwaitMerge,
    /// Tag the merge commit and publish the forge release.
    Publish { merge_commit: CommitId },
}

/// Where a closed milestone's release stands. Every step is read again from the forge, so a
/// release interrupted at any point resumes from where it was.
#[must_use]
pub fn step(view: &ReleaseView) -> ReleaseStep {
    if view.tagged {
        return ReleaseStep::Released;
    }
    match &view.pull_request {
        ReleasePullRequest::Merged(merge_commit) => ReleaseStep::Publish {
            merge_commit: merge_commit.clone(),
        },
        ReleasePullRequest::Open => ReleaseStep::AwaitMerge,
        ReleasePullRequest::Closed => ReleaseStep::Stuck(Stuck::PullRequestClosed),
        ReleasePullRequest::Missing if view.open_issues > 0 => {
            ReleaseStep::Stuck(Stuck::OpenIssues {
                count: view.open_issues,
            })
        }
        ReleasePullRequest::Missing => ReleaseStep::Prepare,
    }
}

/// The closed milestones above `released`, the highest version already tagged, lowest first:
/// releases go out one at a time, in version order. A title that is not semver is skipped.
#[must_use]
pub fn pending<'a>(
    milestones: &'a [Milestone],
    released: Option<&Version>,
) -> Vec<(Version, &'a Milestone)> {
    let mut pending: Vec<_> = milestones
        .iter()
        .filter(|m| !m.open)
        .filter_map(|m| Some((m.title.parse::<Version>().ok()?, m)))
        .filter(|(version, _)| released.is_none_or(|released| version > released))
        .collect();
    pending.sort_by(|(a, _), (b, _)| a.cmp(b));
    pending
}

/// The milestones of a repository by version, highest first: where to look for the latest
/// tagged release.
#[must_use]
pub fn by_version_desc(milestones: &[Milestone]) -> Vec<(Version, &Milestone)> {
    let mut versions: Vec<_> = milestones
        .iter()
        .filter_map(|m| Some((m.title.parse::<Version>().ok()?, m)))
        .collect();
    versions.sort_by(|(a, _), (b, _)| b.cmp(a));
    versions
}

/// The open milestone fournil works on: the one with the lowest version.
#[must_use]
pub fn active(milestones: &[Milestone]) -> Option<(Version, &Milestone)> {
    milestones
        .iter()
        .filter(|m| m.open)
        .filter_map(|m| Some((m.title.parse::<Version>().ok()?, m)))
        .min_by(|(a, _), (b, _)| a.cmp(b))
}

/// Whether an open milestone has nothing left to do: at least one closed issue and no open
/// one. An issue of a ticket closes when its pull request merges.
#[must_use]
pub fn complete(milestone: &Milestone) -> bool {
    milestone.open && milestone.open_issues == 0 && milestone.closed_issues > 0
}

/// Whether `auto_release` closes the milestone now: complete for longer than `grace`, with the
/// default branch's CI green, or absent.
#[must_use]
pub fn auto_close(
    complete_since: jiff::Timestamp,
    now: jiff::Timestamp,
    grace: Duration,
    default_ci: CiStatus,
) -> bool {
    let waited = now.duration_since(complete_since);
    let elapsed = !waited.is_negative() && waited.unsigned_abs() >= grace;
    elapsed && matches!(default_ci, CiStatus::Green | CiStatus::None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn takes_the_note_from_between_the_markers_of_an_edited_body() {
        let body = format!(
            "Releases 1.2.0.\r\n\r\n{NOTE_START}\r\n## Fixes\r\n\r\n- Edited by hand\r\n{NOTE_END}\r\nfooter"
        );

        let note = note_in(&body);

        assert_eq!(note.as_deref(), Some("## Fixes\n\n- Edited by hand\n"));
    }

    #[test]
    fn finds_no_note_once_a_marker_is_gone() {
        let bodies = [
            format!("{NOTE_START}\n- a line"),
            format!("- a line\n{NOTE_END}"),
        ];

        for body in bodies {
            let note = note_in(&body);

            assert_eq!(note, None, "{body}");
        }
    }

    fn version(s: &str) -> Version {
        s.parse().unwrap()
    }

    fn milestone(id: u64, title: &str, open: bool) -> Milestone {
        Milestone {
            id,
            title: title.into(),
            open,
            open_issues: 0,
            closed_issues: 3,
        }
    }

    fn view(pull_request: ReleasePullRequest) -> ReleaseView {
        ReleaseView {
            open_issues: 0,
            tagged: false,
            pull_request,
        }
    }

    fn at(s: &str) -> jiff::Timestamp {
        s.parse().unwrap()
    }

    #[test]
    fn reads_and_writes_back_every_semver_form() {
        let titles = [
            "1.4.0",
            "0.1.0",
            "1.4.0-rc1",
            "2.0.0-alpha.1",
            "10.20.30-x-y",
        ];

        let written: Vec<_> = titles
            .map(|t| t.parse::<Version>().map(|v| v.to_string()))
            .to_vec();

        assert_eq!(written, titles.map(|t| Ok(t.to_owned())).to_vec());
    }

    #[test]
    fn refuses_what_is_not_semver() {
        let titles = [
            "1.4",
            "v1.4.0",
            "1.4.0.1",
            "01.4.0",
            "1.4.0-",
            "1.4.0-rc..1",
            "1.4.0+build",
            "Backlog",
            "",
        ];

        for title in titles {
            let parsed = title.parse::<Version>();

            assert_eq!(parsed, Err(NotSemver(title.into())), "{title}");
        }
    }

    #[test]
    fn orders_versions_by_semver_precedence() {
        let ordered = [
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-alpha.beta",
            "1.0.0-beta.2",
            "1.0.0-beta.11",
            "1.0.0-rc.1",
            "1.0.0",
            "1.2.0",
            "1.10.0",
            "2.0.0",
        ]
        .map(version);
        let mut versions = ordered.clone();
        versions.reverse();

        versions.sort();

        assert_eq!(versions, ordered);
    }

    #[test]
    fn serializes_as_its_title() {
        let release = Release {
            repo: RepoRef::new("github", "acme/shop"),
            version: version("1.2.0"),
        };

        let json = serde_json::to_value(&release).unwrap();

        assert_eq!(
            json,
            serde_json::json!({"repo": {"forge": "github", "path": "acme/shop"}, "version": "1.2.0"})
        );
    }

    #[test]
    fn names_its_branch_and_its_tag_after_the_version() {
        let release = Release {
            repo: RepoRef::new("github", "acme/shop"),
            version: version("1.2.0-rc1"),
        };

        let names = (release.branch(), release.tag());

        assert_eq!(
            names,
            ("fournil/release-1.2.0-rc1".into(), "v1.2.0-rc1".into())
        );
    }

    #[test]
    fn a_tagged_release_is_done_whatever_else_the_forge_says() {
        let views = [
            ReleasePullRequest::Missing,
            ReleasePullRequest::Open,
            ReleasePullRequest::Closed,
            ReleasePullRequest::Merged(CommitId("abc".into())),
        ]
        .map(|pull_request| ReleaseView {
            open_issues: 2,
            tagged: true,
            pull_request,
        });

        for view in views {
            let step = step(&view);

            assert_eq!(step, ReleaseStep::Released, "{view:?}");
        }
    }

    #[test]
    fn a_milestone_closed_with_open_issues_is_left_alone() {
        let view = ReleaseView {
            open_issues: 2,
            ..view(ReleasePullRequest::Missing)
        };

        let step = step(&view);

        assert_eq!(step, ReleaseStep::Stuck(Stuck::OpenIssues { count: 2 }));
    }

    #[test]
    fn a_closed_milestone_with_no_pull_request_yet_is_prepared() {
        let view = view(ReleasePullRequest::Missing);

        let step = step(&view);

        assert_eq!(step, ReleaseStep::Prepare);
    }

    #[test]
    fn an_open_release_pull_request_waits_for_a_person() {
        let view = view(ReleasePullRequest::Open);

        let step = step(&view);

        assert_eq!(step, ReleaseStep::AwaitMerge);
    }

    #[test]
    fn a_merged_release_pull_request_is_published_from_its_merge_commit() {
        let view = view(ReleasePullRequest::Merged(CommitId("abc".into())));

        let step = step(&view);

        assert_eq!(
            step,
            ReleaseStep::Publish {
                merge_commit: CommitId("abc".into())
            }
        );
    }

    #[test]
    fn a_declined_release_pull_request_is_stuck() {
        let view = view(ReleasePullRequest::Closed);

        let step = step(&view);

        assert_eq!(step, ReleaseStep::Stuck(Stuck::PullRequestClosed));
    }

    fn line(text: &str, pull_requests: &[u64]) -> NoteLine {
        NoteLine {
            text: text.into(),
            pull_requests: pull_requests.to_vec(),
        }
    }

    fn note(section: SectionKind, lines: Vec<NoteLine>) -> ReleaseNote {
        ReleaseNote {
            sections: vec![NoteSection { section, lines }],
        }
    }

    #[test]
    fn a_note_citing_every_pull_request_of_the_release_checks_out() {
        let note = note(
            SectionKind::Features,
            vec![line("Carts", &[8, 9]), line("Faster checkout", &[9])],
        );

        let checked = note.check(&[8, 9]);

        assert_eq!(checked, Ok(()));
    }

    #[test]
    fn a_note_must_cite_a_pull_request_on_every_line() {
        let note = note(
            SectionKind::Features,
            vec![line("Carts", &[8]), line("Much better", &[])],
        );

        let checked = note.check(&[8]);

        assert_eq!(checked, Err(NoteError::Uncited("Much better".into())));
    }

    #[test]
    fn a_note_cannot_cite_a_pull_request_outside_the_release() {
        let note = note(SectionKind::Fixes, vec![line("Rounding", &[8, 41])]);

        let checked = note.check(&[8]);

        assert_eq!(checked, Err(NoteError::Unknown(41)));
    }

    #[test]
    fn a_note_must_cover_every_pull_request_of_the_release() {
        let note = note(SectionKind::Fixes, vec![line("Rounding", &[8])]);

        let checked = note.check(&[8, 9, 10]);

        assert_eq!(checked, Err(NoteError::Uncovered(vec![9, 10])));
    }

    #[test]
    fn a_note_line_is_one_line_of_plain_text() {
        let texts = ["", "  ", "Carts\n## Injected", "Carts <!-- /fournil -->"];

        for text in texts {
            let checked = note(SectionKind::Other, vec![line(text, &[8])]).check(&[8]);

            assert_eq!(checked, Err(NoteError::MalformedLine), "{text:?}");
        }
    }

    #[test]
    fn an_empty_note_checks_out_for_a_release_with_no_pull_request() {
        let checked = ReleaseNote::default().check(&[]);

        assert_eq!(checked, Ok(()));
    }

    #[test]
    fn groups_a_note_by_section_in_their_fixed_order() {
        let note = ReleaseNote {
            sections: vec![
                NoteSection {
                    section: SectionKind::Fixes,
                    lines: vec![line("Rounding", &[9])],
                },
                NoteSection {
                    section: SectionKind::BreakingChanges,
                    lines: vec![line("No more v1", &[7])],
                },
                NoteSection {
                    section: SectionKind::Fixes,
                    lines: vec![line("Totals", &[8])],
                },
                NoteSection {
                    section: SectionKind::Features,
                    lines: vec![],
                },
            ],
        };

        let grouped: Vec<_> = note
            .by_section()
            .into_iter()
            .map(|(kind, lines)| {
                (
                    kind,
                    lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>(),
                )
            })
            .collect();

        assert_eq!(
            grouped,
            [
                (SectionKind::BreakingChanges, vec!["No more v1"]),
                (SectionKind::Fixes, vec!["Rounding", "Totals"]),
            ]
        );
    }

    #[test]
    fn releases_closed_milestones_above_the_latest_release_lowest_first() {
        let milestones = [
            milestone(1, "1.0.0", false),
            milestone(2, "1.2.0", false),
            milestone(3, "1.1.0", false),
            milestone(4, "1.3.0", true),
            milestone(5, "Backlog", false),
        ];

        let pending = pending(&milestones, Some(&version("1.0.0")));

        let ids: Vec<_> = pending.iter().map(|(_, m)| m.id).collect();
        assert_eq!(ids, [3, 2]);
    }

    #[test]
    fn with_no_release_yet_every_closed_milestone_is_pending() {
        let milestones = [milestone(1, "0.2.0", false), milestone(2, "0.1.0", false)];

        let pending = pending(&milestones, None);

        let ids: Vec<_> = pending.iter().map(|(_, m)| m.id).collect();
        assert_eq!(ids, [2, 1]);
    }

    #[test]
    fn lists_milestones_from_the_highest_version() {
        let milestones = [
            milestone(1, "1.0.0", false),
            milestone(2, "Backlog", true),
            milestone(3, "1.10.0", true),
            milestone(4, "1.9.0", false),
        ];

        let versions = by_version_desc(&milestones);

        let ids: Vec<_> = versions.iter().map(|(_, m)| m.id).collect();
        assert_eq!(ids, [3, 4, 1]);
    }

    #[test]
    fn works_on_the_lowest_open_milestone() {
        let milestones = [
            milestone(1, "1.0.0", false),
            milestone(2, "1.10.0", true),
            milestone(3, "1.9.0", true),
            milestone(4, "Backlog", true),
        ];

        let active = active(&milestones);

        assert_eq!(active.map(|(_, m)| m.id), Some(3));
    }

    #[test]
    fn a_milestone_is_complete_with_closed_issues_and_no_open_one() {
        let cases = [
            (milestone(1, "1.0.0", true), true),
            (
                Milestone {
                    open_issues: 1,
                    ..milestone(2, "1.0.0", true)
                },
                false,
            ),
            (
                Milestone {
                    closed_issues: 0,
                    ..milestone(3, "1.0.0", true)
                },
                false,
            ),
            (milestone(4, "1.0.0", false), false),
        ];

        for (milestone, expected) in cases {
            let complete = complete(&milestone);

            assert_eq!(complete, expected, "{milestone:?}");
        }
    }

    #[test]
    fn auto_release_closes_after_the_grace_delay_on_green_or_no_ci() {
        let since = at("2026-12-13T10:00:00Z");
        let grace = Duration::from_hours(1);
        let cases = [
            ("2026-12-13T11:00:00Z", CiStatus::Green, true),
            ("2026-12-13T11:00:00Z", CiStatus::None, true),
            ("2026-12-13T10:59:59Z", CiStatus::Green, false),
            ("2026-12-13T09:00:00Z", CiStatus::Green, false),
            ("2026-12-13T12:00:00Z", CiStatus::Red, false),
            (
                "2026-12-13T12:00:00Z",
                CiStatus::Pending {
                    since: at("2026-12-13T11:30:00Z"),
                },
                false,
            ),
        ];

        for (now, ci, expected) in cases {
            let close = auto_close(since, at(now), grace, ci);

            assert_eq!(close, expected, "at {now} with {ci:?}");
        }
    }
}
