//! What a workspace sets for a repository it manages, and the paths of it whose change keeps
//! auto-merge off.

use std::collections::BTreeSet;
use std::num::NonZeroU32;

/// What a workspace attaches a repository for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Usage {
    /// Its tickets are worked on.
    Managed,
    /// The agents read it, and nothing is ever written to it.
    Context,
}

/// The settings of a managed repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositorySettings {
    /// How many tickets of the repository run at once.
    pub concurrency: NonZeroU32,
    pub auto_merge: bool,
    /// When set, only the issues of these accounts become tickets.
    pub allowed_authors: Option<Vec<String>>,
    /// Globs on top of [`DEFAULT_SENSITIVE_PATHS`].
    pub sensitive_paths: Vec<String>,
    /// The labels that put a ticket ahead of the others, the most urgent first: the place of a
    /// label is its rank.
    pub priority_labels: Vec<String>,
}

impl Default for RepositorySettings {
    fn default() -> Self {
        Self {
            concurrency: NonZeroU32::MIN,
            auto_merge: false,
            allowed_authors: None,
            sensitive_paths: Vec::new(),
            priority_labels: Vec::new(),
        }
    }
}

/// The paths through which an agent could widen its own power or get around the gates.
/// Touching one turns auto-merge off for the pull request.
pub const DEFAULT_SENSITIVE_PATHS: &[&str] = &[
    ".github/workflows/**",
    ".github/actions/**",
    ".gitlab-ci.yml",
    ".gitlab/ci/**",
    "**/CODEOWNERS",
    "**/.gitmodules",
    "**/.gitattributes",
    "**/Cargo.toml",
    "**/Cargo.lock",
    "**/package.json",
    "**/package-lock.json",
    "**/pnpm-lock.yaml",
    "**/yarn.lock",
    "**/pyproject.toml",
    "**/uv.lock",
    "**/requirements*.txt",
    "**/go.mod",
    "**/go.sum",
    "**/.claude/**",
    "**/CLAUDE.md",
    "**/.agents/**",
    "**/.pi/**",
    "**/AGENTS.md",
    "mise.toml",
    "mise.lock",
];

impl RepositorySettings {
    /// The rank of a ticket whose issue carries `labels`, the most urgent of theirs, 0 coming
    /// first; `None` with no priority label. The case is ignored, as GitHub does.
    #[must_use]
    pub fn priority(&self, labels: &[String]) -> Option<usize> {
        let carried: BTreeSet<_> = labels.iter().map(|label| label.to_lowercase()).collect();
        self.priority_labels
            .iter()
            .position(|label| carried.contains(&label.to_lowercase()))
    }

    pub fn sensitive_paths(&self) -> impl Iterator<Item = &str> {
        DEFAULT_SENSITIVE_PATHS
            .iter()
            .copied()
            .chain(self.sensitive_paths.iter().map(String::as_str))
    }

    /// The changed `files` that match one of the repository's sensitive paths, and those whose name
    /// is not text, which no glob can name.
    pub fn sensitive_files<'a>(&self, files: &'a [String]) -> Vec<&'a str> {
        files
            .iter()
            .map(String::as_str)
            .filter(|file| {
                file.contains(char::REPLACEMENT_CHARACTER)
                    || self.sensitive_paths().any(|glob| glob_matches(glob, file))
            })
            .collect()
    }
}

/// `**` stands for any number of directories, none included, and `*` for any part of a name.
/// A trailing `/**` matches what is inside the directory, not a file of that name. Both the globs
/// and the names come from people fournil does not trust: neither may make this slow.
fn glob_matches(glob: &str, path: &str) -> bool {
    let glob: Vec<_> = glob.split('/').collect();
    let path: Vec<_> = path.split('/').collect();
    let (mut at, mut name) = (0, 0);
    // The last `**` met, and the first name it does not stand for.
    let mut any = None;
    while name < path.len() {
        match glob.get(at) {
            Some(&"**") if at + 1 == glob.len() => return true,
            Some(&"**") => {
                any = Some((at, name));
                at += 1;
            }
            Some(pattern) if name_matches(pattern, path[name]) => {
                at += 1;
                name += 1;
            }
            _ => match &mut any {
                Some((star, from)) => {
                    *from += 1;
                    (at, name) = (*star + 1, *from);
                }
                None => return false,
            },
        }
    }
    at == glob.len()
}

fn name_matches(pattern: &str, name: &str) -> bool {
    let Some((start, rest)) = pattern.split_once('*') else {
        return pattern == name;
    };
    let Some(mut name) = name.strip_prefix(start) else {
        return false;
    };
    let (middle, end) = rest.rsplit_once('*').unwrap_or(("", rest));
    for part in middle.split('*') {
        let Some(found) = name.find(part) else {
            return false;
        };
        name = &name[found + part.len()..];
    }
    name.ends_with(end)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn guarding_infra() -> RepositorySettings {
        RepositorySettings {
            sensitive_paths: vec!["infra/**".into()],
            ..RepositorySettings::default()
        }
    }

    #[test]
    fn adds_the_repositorys_sensitive_paths_to_the_defaults() {
        let settings = guarding_infra();

        let paths: Vec<_> = settings.sensitive_paths().collect();

        assert_eq!(paths.len(), DEFAULT_SENSITIVE_PATHS.len() + 1);
        assert!(paths.contains(&"infra/**"));
        assert!(paths.contains(&"**/CLAUDE.md"));
    }

    #[test]
    fn finds_the_changed_files_on_a_sensitive_path() {
        let files: Vec<String> = [
            "mise.toml",
            ".github/workflows/ci.yaml",
            "CLAUDE.md",
            "docs/CLAUDE.md",
            "crates/core/Cargo.toml",
            "requirements-dev.txt",
            "infra/dns/main.tf",
            "src/main.rs",
            "mise.toml.bak",
            "infra",
            ".github/dependabot.yml",
        ]
        .map(String::from)
        .to_vec();

        let sensitive = guarding_infra().sensitive_files(&files);

        assert_eq!(sensitive, &files[..7]);
    }

    #[test]
    fn guards_every_file_the_engine_reads_instructions_from() {
        let files: Vec<String> = [
            ".agents/skills/release/SKILL.md",
            ".pi/settings.json",
            ".pi/extensions/gate.ts",
            "AGENTS.md",
            "web/AGENTS.md",
        ]
        .map(String::from)
        .to_vec();

        let sensitive = RepositorySettings::default().sensitive_files(&files);

        assert_eq!(sensitive, files);
    }

    fn ranking(labels: &[&str]) -> RepositorySettings {
        RepositorySettings {
            priority_labels: labels.iter().map(|label| (*label).to_owned()).collect(),
            ..RepositorySettings::default()
        }
    }

    #[test]
    fn ranks_a_ticket_by_the_most_urgent_of_its_priority_labels() {
        let settings = ranking(&["P0", "P1", "P2"]);

        let rank = settings.priority(&["bug".into(), "P2".into(), "P1".into()]);

        assert_eq!(rank, Some(1));
    }

    #[test]
    fn gives_no_rank_to_a_ticket_without_a_priority_label() {
        let settings = ranking(&["P0", "P1"]);

        let rank = settings.priority(&["bug".into(), "P10".into()]);

        assert_eq!(rank, None);
    }

    #[test]
    fn recognises_a_priority_label_whatever_its_case() {
        let settings = ranking(&["Priority: High"]);

        let rank = settings.priority(&["priority: high".into()]);

        assert_eq!(rank, Some(0));
    }

    #[test]
    fn matches_a_name_with_several_stars() {
        let matching = ["a*b*c", "*a*", "a*", "*c", "a**c", "*"];
        let other = ["a*c*b", "*d*", "b*", "*b", "abc*c"];

        for glob in matching {
            assert!(glob_matches(glob, "abc"), "{glob}");
        }
        for glob in other {
            assert!(!glob_matches(glob, "abc"), "{glob}");
        }
    }

    #[test]
    fn matches_directories_on_both_sides_of_two_double_stars() {
        assert!(glob_matches("**/a/**/b.tf", "x/a/y/a/z/b.tf"));
        assert!(glob_matches("**/a/**/b.tf", "a/b.tf"));
        assert!(!glob_matches("**/a/**/b.tf", "x/y/b.tf"));
        assert!(!glob_matches("**/a/**", "x/a"));
    }

    #[test]
    fn answers_at_once_on_a_glob_made_to_be_slow() {
        let glob = format!("{}b", "*a".repeat(120));
        let started = std::time::Instant::now();

        let matches = glob_matches(&glob, &"a".repeat(4096));

        assert!(!matches);
        assert!(started.elapsed() < std::time::Duration::from_secs(1));
    }

    #[test]
    fn takes_a_name_that_is_not_text_for_a_sensitive_path() {
        let files = ["src/\u{fffd}.rs".to_owned(), "src/é.rs".to_owned()];

        let settings = RepositorySettings::default();
        let sensitive = settings.sensitive_files(&files);

        assert_eq!(sensitive, ["src/\u{fffd}.rs"]);
    }
}
