use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::ticket::{IssueNumber, TicketId};

/// GitHub's and GitLab's paths are shorter.
const MAX_PATH_BYTES: usize = 1024;
const SCHEME: &str = "https://";
/// The address of GitHub, the one GitHub fournil reaches: every other forge is a GitLab.
const GITHUB: &str = "github.com";

/// A forge's address, its web URL without the scheme: `github.com`, `gitlab.example:8443`. Two
/// workspaces connected to one forge name it alike.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ForgeId(pub String);

impl ForgeId {
    /// The forge served at `web_url`; `None` unless it is an `https://` URL.
    #[must_use]
    pub fn at(web_url: &str) -> Option<Self> {
        let address = web_url.strip_prefix(SCHEME)?.trim_end_matches('/');
        (!address.is_empty()).then(|| Self(address.to_owned()))
    }

    #[must_use]
    pub fn github() -> Self {
        Self(GITHUB.to_owned())
    }

    #[must_use]
    pub fn kind(&self) -> ForgeKind {
        if self.0 == GITHUB {
            ForgeKind::Github
        } else {
            ForgeKind::Gitlab
        }
    }

    #[must_use]
    pub fn web_url(&self) -> String {
        format!("{SCHEME}{}", self.0)
    }

    /// The forge as one directory name, which no other forge has: `/`, `:` and `%` escaped.
    #[must_use]
    pub fn directory(&self) -> String {
        self.0
            .replace('%', "%25")
            .replace('/', "%2F")
            .replace(':', "%3A")
    }
}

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

/// A repository on a forge: `owner/name` on GitHub, `group/subgroup/project` on GitLab.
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

    /// Whether the path is one a forge gives: names of letters, digits, `.`, `_` and `-`, none
    /// of which leaves the directory it is joined to. fournil keeps files under it.
    #[must_use]
    pub fn is_well_formed(&self) -> bool {
        self.path.len() <= MAX_PATH_BYTES
            && self.path.contains('/')
            && self.path.split('/').all(|name| {
                !matches!(name, "" | "." | "..")
                    && !name.starts_with('-')
                    && !name.to_ascii_lowercase().ends_with(".git")
                    && name
                        .chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            })
    }

    /// Where the forge shows it.
    #[must_use]
    pub fn web_url(&self) -> String {
        format!("{}/{}", self.forge.web_url(), self.path)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("`{0}` is no repository: `<forge>:<path>`")]
pub struct InvalidRepoRef(pub String);

impl FromStr for RepoRef {
    type Err = InvalidRepoRef;

    /// Splits at the last `:`, which no path holds: the one before a port is the forge's.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        s.rsplit_once(':')
            .filter(|(forge, path)| !forge.is_empty() && !path.is_empty())
            .map(|(forge, path)| Self::new(forge, path))
            .ok_or_else(|| InvalidRepoRef(s.to_owned()))
    }
}

impl fmt::Display for RepoRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.forge, self.path)
    }
}

/// One entry of a `Depends-on:` line, as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DependencyRef {
    /// `#12`: the same repository.
    Issue(IssueNumber),
    /// `owner/repo#12`: the same forge.
    Path { path: String, issue: IssueNumber },
    /// The full URL of an issue, on any forge.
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

    /// The ticket the entry points to, read from an issue of `from`; `None` for a URL that is
    /// no issue's.
    #[must_use]
    pub fn resolve(&self, from: &RepoRef) -> Option<TicketId> {
        match self {
            Self::Issue(issue) => Some(TicketId {
                repo: from.clone(),
                issue: *issue,
            }),
            Self::Path { path, issue } => Some(TicketId {
                repo: RepoRef {
                    forge: from.forge.clone(),
                    path: path.clone(),
                },
                issue: *issue,
            }),
            Self::Url(url) => issue_at(url, &from.forge),
        }
    }
}

/// The ticket whose issue `url` shows. The forge's address is the URL's host, unless the URL is
/// under `near`, whose address may hold a path.
fn issue_at(url: &str, near: &ForgeId) -> Option<TicketId> {
    let address = url.strip_prefix(SCHEME)?;
    let under_near = address
        .strip_prefix(near.0.as_str())
        .and_then(|rest| rest.strip_prefix('/'));
    let (forge, rest) = if let Some(rest) = under_near {
        (near.clone(), rest)
    } else {
        let (host, rest) = address.split_once('/')?;
        (ForgeId(host.to_ascii_lowercase()), rest)
    };
    let separator = match forge.kind() {
        ForgeKind::Github => "/issues/",
        ForgeKind::Gitlab => "/-/issues/",
    };
    let (path, number) = rest.trim_end_matches('/').rsplit_once(separator)?;
    if forge.kind() == ForgeKind::Github && path.matches('/').count() != 1 {
        return None;
    }
    let repo = RepoRef {
        forge,
        path: path.to_owned(),
    };
    let issue = IssueNumber(number.parse().ok()?);
    repo.is_well_formed().then_some(TicketId { repo, issue })
}

/// What starts the line of an issue body that names the tickets it depends on.
pub const DEPENDS_ON: &str = "Depends-on:";

/// The entries of the `Depends-on:` lines of an issue body, separated by commas or spaces.
#[must_use]
pub fn parse_depends_on(body: &str) -> Vec<DependencyRef> {
    body.lines()
        .filter_map(|line| line.trim().strip_prefix(DEPENDS_ON))
        .flat_map(|list| list.split([',', ' ']))
        .filter_map(|token| DependencyRef::parse(token.trim()))
        .collect()
}

/// The `Depends-on:` line for `targets` in an issue of `from`, each entry the shortest that
/// reads back to its target; `None` when there are none.
#[must_use]
pub fn depends_on_line(targets: &[TicketId], from: &RepoRef) -> Option<String> {
    let entries: Vec<_> = targets.iter().map(|t| reference(t, from)).collect();
    (!entries.is_empty()).then(|| format!("{DEPENDS_ON} {}", entries.join(", ")))
}

fn reference(target: &TicketId, from: &RepoRef) -> String {
    if target.repo == *from {
        format!("#{}", target.issue)
    } else if target.repo.forge == from.forge {
        format!("{}#{}", target.repo.path, target.issue)
    } else {
        target.web_url()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shop() -> RepoRef {
        RepoRef::new("github.com", "acme/shop")
    }

    fn ticket(forge: &str, path: &str, issue: u64) -> TicketId {
        TicketId {
            repo: RepoRef::new(forge, path),
            issue: IssueNumber(issue),
        }
    }

    #[test]
    fn names_a_forge_after_its_address() {
        let urls = [
            "https://github.com",
            "https://gitlab.example:8443/",
            "https://corp.example/gitlab",
            "http://gitlab.example",
            "https://",
        ];

        let forges = urls.map(|url| ForgeId::at(url).map(|forge| forge.0));

        assert_eq!(
            forges,
            [
                Some("github.com".into()),
                Some("gitlab.example:8443".into()),
                Some("corp.example/gitlab".into()),
                None,
                None
            ]
        );
    }

    #[test]
    fn names_a_directory_apart_for_each_forge() {
        let forges = [
            "corp.example/gitlab",
            "corp.example:8443",
            "corp.example%2Fgitlab",
        ];

        let directories = forges.map(|f| ForgeId(f.into()).directory());

        assert_eq!(
            directories,
            [
                "corp.example%2Fgitlab",
                "corp.example%3A8443",
                "corp.example%252Fgitlab"
            ]
        );
    }

    #[test]
    fn reads_a_repository_back_from_its_name() {
        let repos = [
            shop(),
            RepoRef::new("gitlab.example:8443", "platform/infra/dns"),
        ];

        for repo in repos {
            assert_eq!(repo.to_string().parse(), Ok(repo));
        }
    }

    #[test]
    fn refuses_a_name_without_a_forge_or_a_path() {
        for name in ["acme/shop", ":acme/shop", "github.com:"] {
            let parsed = name.parse::<RepoRef>();

            assert_eq!(parsed, Err(InvalidRepoRef(name.into())));
        }
    }

    #[test]
    fn takes_the_paths_a_forge_gives() {
        for path in [
            "acme/shop",
            "platform/infra/dns",
            "a.b/c_d-e",
            "acme/.github",
        ] {
            assert!(RepoRef::new("github.com", path).is_well_formed(), "{path}");
        }
    }

    #[test]
    fn refuses_a_path_that_could_leave_its_directory() {
        let paths = [
            "acme",
            "../shop",
            "acme/..",
            "acme/./shop",
            "acme//shop",
            "/acme/shop",
            "acme/shop/",
            "acme/-shop",
            "acme/shop.git/x",
            "acme/shop\0",
            "acme/s hop",
            "acme\\shop/x",
        ];

        for path in paths {
            assert!(!RepoRef::new("github.com", path).is_well_formed(), "{path}");
        }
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

        let target = entry.resolve(&shop());

        assert_eq!(target, Some(ticket("github.com", "acme/shop", 12)));
    }

    #[test]
    fn resolves_a_path_on_the_same_forge() {
        let entry = DependencyRef::Path {
            path: "acme/billing".into(),
            issue: IssueNumber(7),
        };

        let target = entry.resolve(&shop());

        assert_eq!(target, Some(ticket("github.com", "acme/billing", 7)));
    }

    #[test]
    fn resolves_an_issue_url_on_each_kind_of_forge() {
        let urls = [
            (
                "https://github.com/acme/billing/issues/7",
                ticket("github.com", "acme/billing", 7),
            ),
            (
                "https://GitLab.corp.example/platform/auth/-/issues/3",
                ticket("gitlab.corp.example", "platform/auth", 3),
            ),
        ];

        for (url, expected) in urls {
            let target = DependencyRef::Url(url.into()).resolve(&shop());

            assert_eq!(target, Some(expected), "{url}");
        }
    }

    #[test]
    fn resolves_an_issue_url_under_the_path_of_its_own_forge() {
        let from = RepoRef::new("corp.example/gitlab", "platform/shop");
        let entry =
            DependencyRef::Url("https://corp.example/gitlab/platform/auth/-/issues/3".into());

        let target = entry.resolve(&from);

        assert_eq!(
            target,
            Some(ticket("corp.example/gitlab", "platform/auth", 3))
        );
    }

    #[test]
    fn resolves_no_url_that_is_not_an_issues() {
        let urls = [
            "http://gitlab.com/acme/shop/-/issues/1",
            "https://gitlab.com/acme/shop/issues/1",
            "https://github.com/acme/shop/pull/1",
            "https://github.com/acme/issues/1",
            "https://gitlab.com/../shop/-/issues/1",
        ];

        for url in urls {
            let target = DependencyRef::Url(url.into()).resolve(&shop());

            assert_eq!(target, None, "{url}");
        }
    }

    #[test]
    fn writes_the_shortest_reference_that_reads_back_to_the_target() {
        let targets = [
            ticket("github.com", "acme/shop", 12),
            ticket("github.com", "acme/billing", 7),
            ticket("gitlab.corp.example", "platform/auth", 3),
        ];

        let line = depends_on_line(&targets, &shop());

        assert_eq!(
            line.as_deref(),
            Some(
                "Depends-on: #12, acme/billing#7, https://gitlab.corp.example/platform/auth/-/issues/3"
            )
        );
    }

    #[test]
    fn links_an_issue_on_each_kind_of_forge() {
        let tickets = [
            ticket("github.com", "acme/shop", 12),
            ticket("gitlab.corp.example", "platform/auth", 3),
        ];

        let urls = tickets.map(|t| t.web_url());

        assert_eq!(
            urls,
            [
                "https://github.com/acme/shop/issues/12",
                "https://gitlab.corp.example/platform/auth/-/issues/3",
            ]
        );
    }
}
