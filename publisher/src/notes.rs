//! Release notes, assembled from the titles and labels of the merged pull requests: they are
//! published to the outside, so nothing in them is written by a model.

use std::fmt::Write;

use domain::ports::forge::MergedPullRequest;

const SECTIONS: [(&str, &[&str]); 4] = [
    ("Breaking changes", &["breaking", "breaking-change"]),
    ("Features", &["enhancement", "feature"]),
    ("Fixes", &["bug", "fix"]),
    ("Dependencies", &["dependencies"]),
];

const OTHER: &str = "Other changes";

fn section(pull_request: &MergedPullRequest) -> &'static str {
    SECTIONS
        .iter()
        .find(|(_, labels)| {
            pull_request
                .labels
                .iter()
                .any(|l| labels.contains(&l.to_lowercase().as_str()))
        })
        .map_or(OTHER, |(title, _)| title)
}

/// The notes of a release: one line per pull request, under the section of its first
/// matching label, in the order the forge listed them.
#[must_use]
pub fn render(pull_requests: &[MergedPullRequest]) -> String {
    if pull_requests.is_empty() {
        return "No pull request was merged since the previous release.\n".to_owned();
    }
    let titles = SECTIONS.iter().map(|(title, _)| *title).chain([OTHER]);
    let mut notes = String::new();
    for title in titles {
        let lines: Vec<_> = pull_requests
            .iter()
            .filter(|pr| section(pr) == title)
            .collect();
        if lines.is_empty() {
            continue;
        }
        if !notes.is_empty() {
            notes.push('\n');
        }
        let _ = writeln!(notes, "## {title}\n");
        for pr in lines {
            let _ = writeln!(notes, "- {} ({})", pr.title.trim(), pr.url);
        }
    }
    notes
}

#[cfg(test)]
mod tests {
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

    #[test]
    fn says_so_when_nothing_was_merged() {
        let notes = render(&[]);

        assert_eq!(
            notes,
            "No pull request was merged since the previous release.\n"
        );
    }
}
