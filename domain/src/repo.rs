use std::collections::BTreeMap;
use std::fmt;

use serde::{Deserialize, Serialize};

use crate::ticket::{IssueNumber, TicketId};

/// The operator's name for one forge instance, the key of `forges` in the configuration.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(transparent)]
pub struct ForgeId(pub String);

impl fmt::Display for ForgeId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ForgeKind {
    Github,
    Gitlab,
}

/// A repository on one of the configured forges: `owner/name` on GitHub,
/// `group/subgroup/project` on GitLab.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RepoRef {
    pub forge: ForgeId,
    pub path: String,
}

impl RepoRef {
    #[must_use]
    pub fn new(forge: &str, path: &str) -> Self {
        Self {
            forge: ForgeId(forge.to_owned()),
            path: path.to_owned(),
        }
    }
}

impl fmt::Display for RepoRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.forge, self.path)
    }
}

/// Repositories of one forge: an exact path, `namespace/*` for the repositories right under a
/// namespace, or `namespace/**` for those at any depth, such as a GitLab group's subgroups.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(test, derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct RepoPattern {
    pub forge: ForgeId,
    pub path: String,
}

impl RepoPattern {
    #[must_use]
    pub fn matches(&self, repo: &RepoRef) -> bool {
        if repo.forge != self.forge {
            return false;
        }
        if let Some(namespace) = self.path.strip_suffix("/**") {
            return repo
                .path
                .strip_prefix(namespace)
                .is_some_and(|rest| rest.len() > 1 && rest.starts_with('/'));
        }
        if let Some(namespace) = self.path.strip_suffix("/*") {
            return repo
                .path
                .strip_prefix(namespace)
                .and_then(|rest| rest.strip_prefix('/'))
                .is_some_and(|name| !name.is_empty() && !name.contains('/'));
        }
        repo.path == self.path
    }
}

/// One entry of a `Depends-on:` line, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyRef {
    /// `#12`: the same repository.
    Issue(IssueNumber),
    /// `owner/repo#12`: the same forge.
    Path { path: String, issue: IssueNumber },
    /// The full URL of an issue, on any configured forge.
    Url(String),
}

impl DependencyRef {
    fn parse(token: &str) -> Option<Self> {
        if token.starts_with("https://") || token.starts_with("http://") {
            return Some(Self::Url(token.to_owned()));
        }
        let (path, number) = token.rsplit_once('#')?;
        let issue = IssueNumber(number.parse().ok()?);
        if path.is_empty() {
            Some(Self::Issue(issue))
        } else {
            Some(Self::Path {
                path: path.to_owned(),
                issue,
            })
        }
    }
}

const DEPENDS_ON: &str = "Depends-on:";

/// The entries of the `Depends-on:` lines of an issue body, separated by commas or spaces.
#[must_use]
pub fn parse_depends_on(body: &str) -> Vec<DependencyRef> {
    body.lines()
        .filter_map(|line| line.trim().strip_prefix(DEPENDS_ON))
        .flat_map(|list| list.split([',', ' ']))
        .filter_map(|token| DependencyRef::parse(token.trim()))
        .collect()
}

/// Where each configured forge serves its web pages: what turns an issue URL into a ticket,
/// and a ticket into a `Depends-on:` entry.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ForgeDirectory {
    forges: BTreeMap<ForgeId, (ForgeKind, String)>,
}

impl ForgeDirectory {
    #[must_use]
    pub fn with(mut self, forge: &ForgeId, kind: ForgeKind, web_url: &str) -> Self {
        self.forges.insert(
            forge.clone(),
            (kind, web_url.trim_end_matches('/').to_owned()),
        );
        self
    }

    /// Where `forge` serves its web pages, or `None` for a forge the directory does not hold.
    #[must_use]
    pub fn web_url(&self, forge: &ForgeId) -> Option<&str> {
        self.forges.get(forge).map(|(_, url)| url.as_str())
    }

    /// The ticket a `Depends-on:` entry points to, read from the issue in `from`; `None` for an
    /// URL on no configured forge.
    #[must_use]
    pub fn resolve(&self, dependency: &DependencyRef, from: &RepoRef) -> Option<TicketId> {
        match dependency {
            DependencyRef::Issue(issue) => Some(TicketId {
                repo: from.clone(),
                issue: *issue,
            }),
            DependencyRef::Path { path, issue } => Some(TicketId {
                repo: RepoRef {
                    forge: from.forge.clone(),
                    path: path.clone(),
                },
                issue: *issue,
            }),
            DependencyRef::Url(url) => self.parse_issue_url(url),
        }
    }

    fn parse_issue_url(&self, url: &str) -> Option<TicketId> {
        self.forges.iter().find_map(|(forge, (kind, web_url))| {
            let rest = url.strip_prefix(web_url.as_str())?.strip_prefix('/')?;
            let separator = match kind {
                ForgeKind::Github => "/issues/",
                ForgeKind::Gitlab => "/-/issues/",
            };
            let (path, number) = rest.trim_end_matches('/').rsplit_once(separator)?;
            if *kind == ForgeKind::Github && path.matches('/').count() != 1 {
                return None;
            }
            Some(TicketId {
                repo: RepoRef {
                    forge: forge.clone(),
                    path: path.to_owned(),
                },
                issue: IssueNumber(number.parse().ok()?),
            })
        })
    }

    /// The shortest `Depends-on:` entry for `target` written in an issue of `from`.
    #[must_use]
    pub fn reference(&self, target: &TicketId, from: &RepoRef) -> Option<String> {
        if target.repo == *from {
            return Some(format!("#{}", target.issue));
        }
        if target.repo.forge == from.forge {
            return Some(format!("{}#{}", target.repo.path, target.issue));
        }
        self.issue_url(target)
    }

    /// The web page of the ticket's issue, or `None` on a forge the directory does not hold.
    #[must_use]
    pub fn issue_url(&self, ticket: &TicketId) -> Option<String> {
        let (kind, web_url) = self.forges.get(&ticket.repo.forge)?;
        let separator = match kind {
            ForgeKind::Github => "issues",
            ForgeKind::Gitlab => "-/issues",
        };
        Some(format!(
            "{web_url}/{}/{separator}/{}",
            ticket.repo.path, ticket.issue
        ))
    }

    /// The `Depends-on:` line for `targets`, or `None` when there are none.
    ///
    /// # Errors
    ///
    /// The first target on a forge the directory does not hold.
    pub fn depends_on_line(
        &self,
        targets: &[TicketId],
        from: &RepoRef,
    ) -> Result<Option<String>, TicketId> {
        if targets.is_empty() {
            return Ok(None);
        }
        let entries = targets
            .iter()
            .map(|t| self.reference(t, from).ok_or_else(|| t.clone()))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Some(format!("{DEPENDS_ON} {}", entries.join(", "))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn directory() -> ForgeDirectory {
        ForgeDirectory::default()
            .with(
                &ForgeId("github".into()),
                ForgeKind::Github,
                "https://github.com",
            )
            .with(
                &ForgeId("corp".into()),
                ForgeKind::Gitlab,
                "https://gitlab.corp.example/",
            )
    }

    fn shop() -> RepoRef {
        RepoRef::new("github", "acme/shop")
    }

    fn ticket(forge: &str, path: &str, issue: u64) -> TicketId {
        TicketId {
            repo: RepoRef::new(forge, path),
            issue: IssueNumber(issue),
        }
    }

    #[test]
    fn gives_a_forges_web_url_without_its_trailing_slash() {
        let directory = ForgeDirectory::default().with(
            &ForgeId("corp".into()),
            ForgeKind::Gitlab,
            "https://gitlab.corp.example/",
        );

        let url = directory.web_url(&ForgeId("corp".into()));

        assert_eq!(url, Some("https://gitlab.corp.example"));
    }

    #[test]
    fn reads_every_form_of_depends_on_entry() {
        let body = "Text #99\n\nDepends-on: #12, acme/billing#7\n  Depends-on: https://gitlab.corp.example/platform/auth/-/issues/3\nnot Depends-on: #5";

        let entries = parse_depends_on(body);

        assert_eq!(
            entries,
            [
                DependencyRef::Issue(IssueNumber(12)),
                DependencyRef::Path {
                    path: "acme/billing".into(),
                    issue: IssueNumber(7)
                },
                DependencyRef::Url("https://gitlab.corp.example/platform/auth/-/issues/3".into()),
            ]
        );
    }

    #[test]
    fn ignores_issue_mentions_outside_depends_on() {
        let body = "Fixes #4 and mentions acme/billing#5.";

        let entries = parse_depends_on(body);

        assert_eq!(entries, []);
    }

    #[test]
    fn resolves_a_bare_number_in_the_same_repository() {
        let entry = DependencyRef::Issue(IssueNumber(12));

        let target = directory().resolve(&entry, &shop());

        assert_eq!(target, Some(ticket("github", "acme/shop", 12)));
    }

    #[test]
    fn resolves_a_path_on_the_same_forge() {
        let entry = DependencyRef::Path {
            path: "acme/billing".into(),
            issue: IssueNumber(7),
        };

        let target = directory().resolve(&entry, &shop());

        assert_eq!(target, Some(ticket("github", "acme/billing", 7)));
    }

    #[test]
    fn resolves_an_issue_url_on_each_kind_of_forge() {
        let urls = [
            (
                "https://github.com/acme/billing/issues/7",
                ticket("github", "acme/billing", 7),
            ),
            (
                "https://gitlab.corp.example/platform/auth/-/issues/3",
                ticket("corp", "platform/auth", 3),
            ),
        ];

        for (url, expected) in urls {
            let target = directory().resolve(&DependencyRef::Url(url.into()), &shop());

            assert_eq!(target, Some(expected), "{url}");
        }
    }

    #[test]
    fn resolves_no_url_off_the_configured_forges_or_not_an_issue() {
        let urls = [
            "https://gitlab.com/acme/shop/-/issues/1",
            "https://github.com/acme/shop/pull/1",
            "https://github.com/acme/issues/1",
        ];

        for url in urls {
            let target = directory().resolve(&DependencyRef::Url(url.into()), &shop());

            assert_eq!(target, None, "{url}");
        }
    }

    #[test]
    fn writes_the_shortest_reference_that_reads_back_to_the_target() {
        let targets = [
            ticket("github", "acme/shop", 12),
            ticket("github", "acme/billing", 7),
            ticket("corp", "platform/auth", 3),
        ];

        let line = directory().depends_on_line(&targets, &shop());

        assert_eq!(
            line,
            Ok(Some(
                "Depends-on: #12, acme/billing#7, https://gitlab.corp.example/platform/auth/-/issues/3"
                    .into()
            ))
        );
    }

    #[test]
    fn links_an_issue_on_each_kind_of_forge() {
        let tickets = [
            ticket("github", "acme/shop", 12),
            ticket("corp", "platform/auth", 3),
            ticket("elsewhere", "x/y", 1),
        ];

        let urls = tickets.map(|t| directory().issue_url(&t));

        assert_eq!(
            urls,
            [
                Some("https://github.com/acme/shop/issues/12".into()),
                Some("https://gitlab.corp.example/platform/auth/-/issues/3".into()),
                None,
            ]
        );
    }

    #[test]
    fn refuses_a_reference_on_an_unknown_forge() {
        let targets = [ticket("elsewhere", "x/y", 1)];

        let line = directory().depends_on_line(&targets, &shop());

        assert_eq!(line, Err(ticket("elsewhere", "x/y", 1)));
    }

    #[test]
    fn matches_an_exact_path_on_its_forge_only() {
        let pattern = RepoPattern {
            forge: ForgeId("github".into()),
            path: "acme/shop".into(),
        };

        let matches = [shop(), RepoRef::new("corp", "acme/shop")].map(|r| pattern.matches(&r));

        assert_eq!(matches, [true, false]);
    }

    #[test]
    fn matches_one_level_under_a_namespace_with_a_star() {
        let pattern = RepoPattern {
            forge: ForgeId("corp".into()),
            path: "platform/*".into(),
        };
        let repos = [
            "platform/auth",
            "platform/infra/dns",
            "platform",
            "platforms/x",
        ];

        let matches = repos.map(|p| pattern.matches(&RepoRef::new("corp", p)));

        assert_eq!(matches, [true, false, false, false]);
    }

    #[test]
    fn matches_any_depth_under_a_namespace_with_two_stars() {
        let pattern = RepoPattern {
            forge: ForgeId("corp".into()),
            path: "platform/**".into(),
        };
        let repos = [
            "platform/auth",
            "platform/infra/dns",
            "platform",
            "platforms/x",
        ];

        let matches = repos.map(|p| pattern.matches(&RepoRef::new("corp", p)));

        assert_eq!(matches, [true, true, false, false]);
    }
}
