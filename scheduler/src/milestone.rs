//! The milestone a repository works on: its open milestone with the lowest version.

use std::cmp::Ordering;

use domain::ticket::Milestone;

#[derive(Debug, PartialEq, Eq)]
struct Version<'a> {
    core: [u64; 3],
    prerelease: Option<&'a str>,
}

impl<'a> Version<'a> {
    fn parse(title: &'a str) -> Option<Self> {
        let (core, prerelease) = match title.split_once('-') {
            Some((core, pre)) if !pre.is_empty() => (core, Some(pre)),
            Some(_) => return None,
            None => (title, None),
        };
        let mut parts = core.split('.').map(|p| {
            (!p.is_empty() && (p == "0" || !p.starts_with('0')))
                .then(|| p.parse().ok())
                .flatten()
        });
        let core = [parts.next()??, parts.next()??, parts.next()??];
        parts.next().is_none().then_some(Self { core, prerelease })
    }
}

impl Ord for Version<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.prerelease, other.prerelease) {
                (None, None) => Ordering::Equal,
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for Version<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// The open milestone with the lowest version; a title that is not semver is never active.
#[must_use]
pub fn active(milestones: &[Milestone]) -> Option<&Milestone> {
    milestones
        .iter()
        .filter(|m| m.open)
        .filter_map(|m| Some((Version::parse(&m.title)?, m)))
        .min_by(|(a, _), (b, _)| a.cmp(b))
        .map(|(_, m)| m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn milestone(id: u64, title: &str, open: bool) -> Milestone {
        Milestone {
            id,
            title: title.into(),
            open,
            open_issues: 0,
            closed_issues: 0,
        }
    }

    #[test]
    fn works_on_the_open_milestone_with_the_lowest_version() {
        let milestones = [
            milestone(1, "1.10.0", true),
            milestone(2, "1.9.0", true),
            milestone(3, "1.2.0", false),
            milestone(4, "backlog", true),
        ];

        let found = active(&milestones);

        assert_eq!(found.map(|m| m.id), Some(2));
    }

    #[test]
    fn puts_a_prerelease_before_its_release() {
        let milestones = [
            milestone(1, "2.0.0", true),
            milestone(2, "2.0.0-rc.1", true),
        ];

        let found = active(&milestones);

        assert_eq!(found.map(|m| m.id), Some(2));
    }

    #[test]
    fn has_none_without_an_open_semver_milestone() {
        let milestones = [
            milestone(1, "v1.0.0", true),
            milestone(2, "1.0", true),
            milestone(3, "01.0.0", true),
            milestone(4, "1.0.0", false),
        ];

        let found = active(&milestones);

        assert_eq!(found, None);
    }
}
