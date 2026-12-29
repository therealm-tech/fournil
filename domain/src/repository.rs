//! What a workspace sets for a repository it manages, and the paths of it whose change keeps
//! auto-merge off.

use std::collections::BTreeSet;
use std::fmt;
use std::num::NonZeroU32;

use crate::tools::Tooling;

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
    /// Globs on top of the workspace's.
    pub sensitive_paths: Vec<String>,
    /// The labels that put a ticket ahead of the others, the most urgent first: the place of a
    /// label is its rank.
    pub priority_labels: Vec<String>,
    /// Globs of the files the workspace's sensitive paths leave alone in this repository.
    pub allowed_paths: Vec<String>,
    pub tooling: Tooling,
}

impl Default for RepositorySettings {
    fn default() -> Self {
        Self {
            concurrency: NonZeroU32::MIN,
            auto_merge: false,
            allowed_authors: None,
            sensitive_paths: Vec::new(),
            priority_labels: Vec::new(),
            allowed_paths: Vec::new(),
            tooling: Tooling::Default,
        }
    }
}

/// The most globs one list holds.
pub const MAX_GLOBS: usize = 100;

/// How much matching one list of changed files is worth, in bytes compared: a hundred globs over
/// thousands of files take a fraction of it.
const MATCHING: usize = 100_000_000;

/// Whether `glob` is one a list may hold: on one line, shallow enough to match quickly, and
/// written so that it can match something. `infra/` or `/infra/**` would guard nothing.
#[must_use]
pub fn is_glob(glob: &str) -> bool {
    let name =
        |name: &str| !matches!(name, "" | "." | "..") && (name == "**" || !name.contains("**"));
    glob.len() <= 255
        && glob.trim() == glob
        && !glob.contains(char::is_control)
        && glob.split('/').count() <= 16
        && glob.split('/').all(name)
}

/// Why a person merges a change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sensitive<'a> {
    File(&'a str),
    /// It has too many files to match them all.
    TooLarge,
}

impl fmt::Display for Sensitive<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::File(file) => write!(f, "{file} is a sensitive path"),
            Self::TooLarge => {
                f.write_str("the change is too large to match against the sensitive paths")
            }
        }
    }
}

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

    /// The changed `files` on a sensitive path of the repository or of its `workspace`, and those
    /// whose name is not text, which no glob can name.
    #[must_use]
    pub fn sensitive_files<'a>(
        &self,
        workspace: &[String],
        files: &'a [String],
    ) -> Vec<Sensitive<'a>> {
        let (workspace, own) = (split(workspace), split(&self.sensitive_paths));
        let allowed = split(&self.allowed_paths);
        let mut left = MATCHING;
        let mut sensitive = Vec::new();
        for file in files {
            let path: Vec<_> = file.split('/').collect();
            let mut on = |globs: &[Vec<&str>]| globs.iter().any(|g| matches(g, &path, &mut left));
            let guarded = file.contains(char::REPLACEMENT_CHARACTER)
                || on(&own)
                || (on(&workspace) && !on(&allowed));
            if left == 0 {
                sensitive.push(Sensitive::TooLarge);
                break;
            }
            if guarded {
                sensitive.push(Sensitive::File(file));
            }
        }
        sensitive
    }
}

fn split(globs: &[String]) -> Vec<Vec<&str>> {
    globs.iter().map(|glob| glob.split('/').collect()).collect()
}

/// `**` stands for any number of directories, none included, and `*` for any part of a name.
/// A trailing `/**` matches what is inside the directory, not a file of that name. Both the globs
/// and the names come from people fournil does not trust: what comparing them costs is taken from
/// `left`, and nothing matches once it is spent.
fn matches(glob: &[&str], path: &[&str], left: &mut usize) -> bool {
    let (mut at, mut name) = (0, 0);
    // The last `**` met, and the first name it does not stand for.
    let mut any = None;
    while name < path.len() {
        let pattern = glob.get(at).copied();
        *left = left.saturating_sub(8 + pattern.map_or(0, str::len) + path[name].len());
        if *left == 0 {
            return false;
        }
        match pattern {
            Some("**") if at + 1 == glob.len() => return true,
            Some("**") => {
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

    fn glob_matches(glob: &str, path: &str) -> bool {
        let (glob, path): (Vec<_>, Vec<_>) = (glob.split('/').collect(), path.split('/').collect());
        matches(&glob, &path, &mut MATCHING.clone())
    }

    fn on(files: &[String]) -> Vec<Sensitive<'_>> {
        files.iter().map(|file| Sensitive::File(file)).collect()
    }

    fn guarding_infra() -> RepositorySettings {
        RepositorySettings {
            sensitive_paths: vec!["infra/**".into()],
            ..RepositorySettings::default()
        }
    }

    fn workspace() -> Vec<String> {
        crate::config::default_sensitive_paths()
    }

    #[test]
    fn leaves_alone_the_files_the_repository_allows() {
        let settings = RepositorySettings {
            allowed_paths: vec!["docs/**".into()],
            ..RepositorySettings::default()
        };
        let files = ["docs/package.json".to_owned(), "package.json".to_owned()];

        let sensitive = settings.sensitive_files(&workspace(), &files);

        assert_eq!(sensitive, [Sensitive::File("package.json")]);
    }

    #[test]
    fn allows_no_file_the_repository_itself_holds_sensitive() {
        let settings = RepositorySettings {
            allowed_paths: vec!["**".into()],
            ..guarding_infra()
        };
        let files = ["infra/dns.tf".to_owned(), "mise.toml".to_owned()];

        let sensitive = settings.sensitive_files(&workspace(), &files);

        assert_eq!(sensitive, [Sensitive::File("infra/dns.tf")]);
    }

    #[test]
    fn holds_nothing_sensitive_in_a_workspace_that_emptied_its_list() {
        let files = ["mise.toml".to_owned()];

        let sensitive = RepositorySettings::default().sensitive_files(&[], &files);

        assert_eq!(sensitive, []);
    }

    #[test]
    fn takes_no_glob_too_deep_to_match_quickly() {
        assert!(is_glob(&("**/".repeat(15) + "a")));
        assert!(!is_glob(&("**/".repeat(16) + "a")));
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

        let sensitive = guarding_infra().sensitive_files(&workspace(), &files);

        assert_eq!(sensitive, on(&files[..7]));
    }

    #[test]
    fn guards_every_file_the_engine_reads_instructions_from() {
        let files: Vec<String> = [
            ".agents/skills/release/SKILL.md",
            ".pi/settings.json",
            ".pi/extensions/gate.ts",
            "AGENTS.md",
            "web/AGENTS.md",
            "AGENTS.override.md",
            "web/AGENTS.override.md",
            "AGENTS.MD",
            "CLAUDE.md",
            "CLAUDE.MD",
        ]
        .map(String::from)
        .to_vec();

        let sensitive = RepositorySettings::default().sensitive_files(&workspace(), &files);

        assert_eq!(sensitive, on(&files));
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
    fn leaves_to_a_person_a_change_too_large_to_match_against_globs_made_to_be_slow() {
        let slow = |i: usize| format!("**/{}{i}", "a*/".repeat(14));
        let settings = RepositorySettings {
            sensitive_paths: (0..MAX_GLOBS).map(slow).collect(),
            ..RepositorySettings::default()
        };
        let files = vec!["a/".repeat(2048) + "b"; 100_000];

        let sensitive = settings.sensitive_files(&[], &files);

        assert_eq!(sensitive, [Sensitive::TooLarge]);
    }

    #[test]
    fn matches_every_file_of_a_large_change_against_full_lists() {
        let list = |name: &str| {
            (0..MAX_GLOBS)
                .map(|i| format!("**/{name}-{i}/**"))
                .collect()
        };
        let settings = RepositorySettings {
            sensitive_paths: list("own"),
            ..RepositorySettings::default()
        };
        let workspace: Vec<String> = list("shared");
        let files: Vec<_> = (0..3000).map(|i| format!("src/shop/cart/{i}.rs")).collect();

        let sensitive = settings.sensitive_files(&workspace, &files);

        assert_eq!(sensitive, []);
    }

    #[test]
    fn takes_no_glob_written_so_that_it_guards_nothing() {
        for glob in [
            "",
            "infra/",
            "/infra/**",
            "./infra/**",
            "infra//**",
            "../a",
            "infra/**.tf",
        ] {
            assert!(!is_glob(glob), "{glob}");
        }
        for glob in ["infra/**", "**/*.tf", "app/[slug]/page.tsx", "infra"] {
            assert!(is_glob(glob), "{glob}");
        }
    }

    #[test]
    fn takes_a_name_that_is_not_text_for_a_sensitive_path() {
        let files = ["src/\u{fffd}.rs".to_owned(), "src/é.rs".to_owned()];

        let settings = RepositorySettings {
            allowed_paths: vec!["**".into()],
            ..RepositorySettings::default()
        };
        let sensitive = settings.sensitive_files(&workspace(), &files);

        assert_eq!(sensitive, [Sensitive::File("src/\u{fffd}.rs")]);
    }
}
