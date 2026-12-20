use serde::{Deserialize, Serialize};

use crate::release::ReleaseNote;

/// What the agent of a run is asked to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    SpecCheck,
    Author,
    Reviewer,
    /// Makes the release commit of a closed milestone and writes its note.
    Releaser,
}

impl Role {
    pub const ALL: [Self; 4] = [
        Self::SpecCheck,
        Self::Author,
        Self::Reviewer,
        Self::Releaser,
    ];
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SpecCheckOutcome {
    Ready,
    NeedsInput { questions: Vec<String> },
}

/// The author's own account of its run. Its commits are the run's bundle, which the runner
/// records in the manifest beside this outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum AuthorOutcome {
    /// The change is committed; the summary goes into the pull request.
    Done {
        summary: String,
    },
    NeedsInput {
        questions: Vec<String>,
    },
    NothingToDo {
        reason: String,
    },
    /// The failure is not the change's: the CI is rerun as is.
    Flaky {
        reason: String,
    },
    Failed {
        reason: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReviewComment {
    /// The file the comment is about, or `None` for the change as a whole.
    pub path: Option<String>,
    pub line: Option<u32>,
    pub body: String,
}

/// The reviewer's verdict. It is posted as a comment, never as an approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum Verdict {
    Approve,
    RequestChanges { comments: Vec<ReviewComment> },
    NeedsHuman { reason: String },
}

/// The releaser's account of its run. Its commit is the run's bundle, which goes to the
/// release pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum ReleaserOutcome {
    /// The release commit is made; the note goes into the release pull request.
    Done {
        note: ReleaseNote,
    },
    Failed {
        reason: String,
    },
}

/// The structured outcome an engine returns, by role.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "role", content = "result", rename_all = "snake_case")]
pub enum Outcome {
    SpecCheck(SpecCheckOutcome),
    Author(AuthorOutcome),
    Reviewer(Verdict),
    Releaser(ReleaserOutcome),
}

impl Outcome {
    #[must_use]
    pub fn role(&self) -> Role {
        match self {
            Self::SpecCheck(_) => Role::SpecCheck,
            Self::Author(_) => Role::Author,
            Self::Reviewer(_) => Role::Reviewer,
            Self::Releaser(_) => Role::Releaser,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_outcome_serializes_with_its_role_and_outcome_tags() {
        let outcome = Outcome::Author(AuthorOutcome::NeedsInput {
            questions: vec!["Which currency?".into()],
        });

        let json = serde_json::to_value(&outcome).unwrap();

        assert_eq!(
            json,
            serde_json::json!({
                "role": "author",
                "result": {"outcome": "needs_input", "questions": ["Which currency?"]},
            })
        );
    }

    #[test]
    fn an_outcome_deserializes_from_its_tags() {
        let json = serde_json::json!({
            "role": "reviewer",
            "result": {"outcome": "needs_human", "reason": "touches billing"},
        });

        let outcome: Outcome = serde_json::from_value(json).unwrap();

        assert_eq!(
            outcome,
            Outcome::Reviewer(Verdict::NeedsHuman {
                reason: "touches billing".into()
            })
        );
    }

    #[test]
    fn an_outcome_names_its_role() {
        let outcomes = [
            Outcome::SpecCheck(SpecCheckOutcome::Ready),
            Outcome::Author(AuthorOutcome::Failed {
                reason: "no network".into(),
            }),
            Outcome::Reviewer(Verdict::Approve),
            Outcome::Releaser(ReleaserOutcome::Failed {
                reason: "no lockfile tool".into(),
            }),
        ];

        let roles = outcomes.map(|o| o.role());

        assert_eq!(
            roles,
            [
                Role::SpecCheck,
                Role::Author,
                Role::Reviewer,
                Role::Releaser
            ]
        );
    }
}
