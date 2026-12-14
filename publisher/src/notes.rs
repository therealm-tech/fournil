//! Release notes. The releaser's note is checked against the release's pull requests and
//! rendered here, with their links; when it does not check out, the note is assembled from
//! their titles and labels instead. Either goes into the release pull request between two
//! markers, and what a person leaves there is what gets published.

use std::fmt::Write;

use domain::ports::forge::MergedPullRequest;
use domain::release::{ReleaseNote, SectionKind};

const LABELS: [(SectionKind, &[&str]); 4] = [
    (
        SectionKind::BreakingChanges,
        &["breaking", "breaking-change"],
    ),
    (SectionKind::Features, &["enhancement", "feature"]),
    (SectionKind::Fixes, &["bug", "fix"]),
    (SectionKind::Dependencies, &["dependencies"]),
];

const NOTHING_MERGED: &str = "No pull request was merged since the previous release.\n";

/// Where the note starts and ends in the body of the release pull request.
pub const START: &str = "<!-- fournil:release-note -->";
pub const END: &str = "<!-- /fournil:release-note -->";

fn section(pull_request: &MergedPullRequest) -> SectionKind {
    LABELS
        .iter()
        .find(|(_, labels)| {
            pull_request
                .labels
                .iter()
                .any(|l| labels.contains(&l.to_lowercase().as_str()))
        })
        .map_or(SectionKind::Other, |(kind, _)| *kind)
}

/// Writes the sections in their fixed order, each with its lines, leaving out the empty ones.
fn write_sections(sections: Vec<(SectionKind, Vec<String>)>) -> String {
    let mut notes = String::new();
    for (kind, lines) in sections.into_iter().filter(|(_, l)| !l.is_empty()) {
        if !notes.is_empty() {
            notes.push('\n');
        }
        let _ = writeln!(notes, "## {}\n", kind.title());
        for line in lines {
            let _ = writeln!(notes, "- {line}");
        }
    }
    notes
}

/// The notes of a release from its pull requests alone: one line per pull request, under the
/// section of its first matching label, in the order the forge listed them.
#[must_use]
pub fn render(pull_requests: &[MergedPullRequest]) -> String {
    if pull_requests.is_empty() {
        return NOTHING_MERGED.to_owned();
    }
    write_sections(
        SectionKind::ALL
            .into_iter()
            .map(|kind| {
                let lines = pull_requests
                    .iter()
                    .filter(|pr| section(pr) == kind)
                    .map(|pr| format!("{} ({})", pr.title.trim(), pr.url))
                    .collect();
                (kind, lines)
            })
            .collect(),
    )
}

/// The releaser's note, each line followed by the links of its pull requests. It must have
/// passed [`ReleaseNote::check`] against `pull_requests`.
#[must_use]
pub fn render_note(note: &ReleaseNote, pull_requests: &[MergedPullRequest]) -> String {
    if pull_requests.is_empty() {
        return NOTHING_MERGED.to_owned();
    }
    let url = |number: &u64| {
        pull_requests
            .iter()
            .find(|pr| pr.number == *number)
            .map_or_else(|| format!("#{number}"), |pr| pr.url.clone())
    };
    write_sections(
        note.by_section()
            .into_iter()
            .map(|(kind, lines)| {
                let lines = lines
                    .into_iter()
                    .map(|line| {
                        let links: Vec<_> = line.pull_requests.iter().map(url).collect();
                        format!("{} ({})", line.text.trim(), links.join(", "))
                    })
                    .collect();
                (kind, lines)
            })
            .collect(),
    )
}

/// The note between the markers of a pull request's body, `None` once a person removed them.
#[must_use]
pub fn extract(body: &str) -> Option<String> {
    let body = body.replace("\r\n", "\n");
    let (_, rest) = body.split_once(START)?;
    let (note, _) = rest.split_once(END)?;
    Some(format!("{}\n", note.trim()))
}

#[cfg(test)]
mod tests {
    use domain::release::{NoteLine, NoteSection};

    use super::*;

    fn merged(number: u64, title: &str, labels: &[&str]) -> MergedPullRequest {
        MergedPullRequest {
            number,
            title: title.into(),
            labels: labels.iter().map(|l| (*l).to_owned()).collect(),
            url: format!("https://github.com/acme/shop/pull/{number}"),
        }
    }

    #[test]
    fn sorts_pull_requests_into_sections_by_label() {
        let pull_requests = [
            merged(1, "add a cart", &["enhancement"]),
            merged(2, "fix rounding", &["Bug"]),
            merged(3, "drop the v1 API", &["breaking", "enhancement"]),
            merged(4, "bump serde", &["dependencies"]),
            merged(5, "tidy the README", &[]),
        ];

        let notes = render(&pull_requests);

        assert_eq!(
            notes,
            "## Breaking changes\n\n\
             - drop the v1 API (https://github.com/acme/shop/pull/3)\n\
             \n## Features\n\n\
             - add a cart (https://github.com/acme/shop/pull/1)\n\
             \n## Fixes\n\n\
             - fix rounding (https://github.com/acme/shop/pull/2)\n\
             \n## Dependencies\n\n\
             - bump serde (https://github.com/acme/shop/pull/4)\n\
             \n## Other changes\n\n\
             - tidy the README (https://github.com/acme/shop/pull/5)\n"
        );
    }

    #[test]
    fn leaves_out_the_sections_nothing_falls_in() {
        let pull_requests = [merged(1, "add a cart", &["feature"])];

        let notes = render(&pull_requests);

        assert_eq!(
            notes,
            "## Features\n\n- add a cart (https://github.com/acme/shop/pull/1)\n"
        );
    }

    fn line(text: &str, pull_requests: &[u64]) -> NoteLine {
        NoteLine {
            text: text.into(),
            pull_requests: pull_requests.to_vec(),
        }
    }

    #[test]
    fn renders_the_releasers_note_with_the_links_of_its_pull_requests() {
        let pull_requests = [
            merged(7, "drop v1", &[]),
            merged(8, "add a cart", &[]),
            merged(9, "cart totals", &[]),
        ];
        let note = ReleaseNote {
            sections: vec![
                NoteSection {
                    section: SectionKind::Features,
                    lines: vec![line("Shoppers can fill a cart.", &[8, 9])],
                },
                NoteSection {
                    section: SectionKind::BreakingChanges,
                    lines: vec![line("The v1 API is gone.", &[7])],
                },
            ],
        };

        let notes = render_note(&note, &pull_requests);

        assert_eq!(
            notes,
            "## Breaking changes\n\n\
             - The v1 API is gone. (https://github.com/acme/shop/pull/7)\n\
             \n## Features\n\n\
             - Shoppers can fill a cart. (https://github.com/acme/shop/pull/8, \
             https://github.com/acme/shop/pull/9)\n"
        );
    }

    #[test]
    fn takes_the_note_from_between_the_markers_of_an_edited_body() {
        let body = format!(
            "Releases 1.2.0.\r\n\r\n{START}\r\n## Fixes\r\n\r\n- Edited by hand\r\n{END}\r\nfooter"
        );

        let note = extract(&body);

        assert_eq!(note.as_deref(), Some("## Fixes\n\n- Edited by hand\n"));
    }

    #[test]
    fn finds_no_note_once_a_marker_is_gone() {
        let bodies = [format!("{START}\n- a line"), format!("- a line\n{END}")];

        for body in bodies {
            let note = extract(&body);

            assert_eq!(note, None, "{body}");
        }
    }

    #[test]
    fn says_so_when_nothing_was_merged() {
        let notes = render(&[]);

        assert_eq!(
            notes,
            "No pull request was merged since the previous release.\n"
        );
    }
}
