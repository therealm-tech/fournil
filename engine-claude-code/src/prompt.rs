use std::fmt::Write as _;
use std::path::Path;

use domain::outcome::{ReviewComment, Role};
use domain::run::{Feedback, RunInput, RunSpec, TicketText};
use serde_json::{Value, json};

/// What the agent is for. It stays the same across a session's resumes: Claude Code records the
/// system prompt once per conversation.
pub fn system(role: Role) -> &'static str {
    match role {
        Role::SpecCheck => {
            "You check a ticket before anyone works on it. Read it, and the repository in the \
             working directory where it helps. Answer `ready` when a developer could implement \
             it without asking anything: its acceptance criteria are testable and nothing it \
             needs is left open. Otherwise answer `needs_input` with the questions to put to its \
             author, each one answerable on its own. Change no file."
        }
        Role::Author => {
            "You implement one ticket in the repository of the working directory, on the branch \
             checked out. Follow the repository's own conventions, its CLAUDE.md and skills \
             included. Commit your work on this branch with git: your commits are the only \
             thing kept from this run, and nothing outside them is. Never push. End with \
             `done` and a summary of the change for its pull request; `needs_input` with \
             questions when the ticket leaves something open that only its author can settle; \
             `nothing_to_do` when the repository already does what the ticket asks; `flaky` \
             when the CI failure you were asked to fix is not caused by the change; `failed` \
             when you cannot finish."
        }
        Role::Reviewer => {
            "You review a change proposed for the repository of the working directory, which \
             is checked out at the base branch, without the change: the diff is in the message. \
             Check that it does what its ticket asks, is correct, tested, and follows the \
             repository's conventions. Answer `approve`, `request_changes` with comments the \
             author can act on, or `needs_human` when a person must decide. Change no file."
        }
    }
}

/// The built-in tools of a role that must change nothing.
pub fn tools(role: Role) -> Option<&'static str> {
    match role {
        Role::SpecCheck | Role::Reviewer => Some("Read,Grep,Glob"),
        Role::Author => None,
    }
}

fn string() -> Value {
    json!({"type": "string"})
}

fn strings() -> Value {
    json!({"type": "array", "items": {"type": "string"}})
}

/// The schema of the role's outcome: one flat object, read back into the domain's outcome
/// types, which check that the fields an outcome needs are there.
pub fn schema(role: Role) -> Value {
    let (outcomes, fields) = match role {
        Role::SpecCheck => (
            json!(["ready", "needs_input"]),
            json!({"questions": strings()}),
        ),
        Role::Author => (
            json!(["done", "needs_input", "nothing_to_do", "flaky", "failed"]),
            json!({"summary": string(), "questions": strings(), "reason": string()}),
        ),
        Role::Reviewer => (
            json!(["approve", "request_changes", "needs_human"]),
            json!({
                "comments": {
                    "type": "array",
                    "items": {
                        "type": "object",
                        "properties": {
                            "path": {"type": ["string", "null"]},
                            "line": {"type": ["integer", "null"], "minimum": 1},
                            "body": string(),
                        },
                        "required": ["body"],
                        "additionalProperties": false,
                    },
                },
                "reason": string(),
            }),
        ),
    };
    let mut properties = json!({"outcome": {"type": "string", "enum": outcomes}});
    if let (Some(all), Value::Object(fields)) = (properties.as_object_mut(), fields) {
        all.extend(fields);
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": ["outcome"],
        "additionalProperties": false,
    })
}

/// The message the run starts with, given on standard input.
pub fn message(spec: &RunSpec, mirrors: &Path) -> String {
    let mut text = match &spec.input {
        RunInput::Ticket(ticket) => ticket_text(ticket),
        RunInput::FollowUp(feedback) => feedback_text(feedback, spec),
        RunInput::Review { ticket, diff } => {
            format!(
                "{}\n# The change\n\n```diff\n{diff}\n```\n",
                ticket_text(ticket)
            )
        }
    };
    let _ = write!(
        text,
        "\nThe project's other repositories are mirrored, read-only, in `{dir}`: \
         `{dir}/catalogue.json` lists them. Clone from there what you need to read, outside the \
         working directory.\n",
        dir = mirrors.display(),
    );
    text
}

fn ticket_text(ticket: &TicketText) -> String {
    format!("# Ticket: {}\n\n{}\n", ticket.title, ticket.body)
}

fn feedback_text(feedback: &Feedback, spec: &RunSpec) -> String {
    match feedback {
        Feedback::Answers { replies } => {
            let mut text = String::from("Your questions were answered:\n");
            for reply in replies {
                let _ = write!(text, "\n**@{}**:\n\n{}\n", reply.author.login, reply.body);
            }
            text
        }
        Feedback::CiFailed { failures } => {
            let mut text = String::from("The CI failed on your change. Fix it.\n");
            for failure in failures {
                let _ = write!(
                    text,
                    "\n## {}\n\n```\n{}\n```\n",
                    failure.check, failure.log
                );
            }
            text
        }
        Feedback::ChangesRequested { comments } => {
            let mut text = String::from("Changes were requested on your change. Make them.\n\n");
            for comment in comments {
                let _ = writeln!(text, "- {}{}", location(comment), comment.body);
            }
            text
        }
        Feedback::RebaseConflict { files } => {
            let mut text = format!(
                "Your branch conflicts with the base branch. Rebase it onto `{}` and resolve \
                 the conflicts, in:\n\n",
                spec.workspace.target.base
            );
            for file in files {
                let _ = writeln!(text, "- `{file}`");
            }
            text
        }
        Feedback::Retry { reason } => {
            format!("Your previous attempt failed: {reason}\n\nTry again.\n")
        }
    }
}

fn location(comment: &ReviewComment) -> String {
    match (&comment.path, comment.line) {
        (Some(path), Some(line)) => format!("`{path}:{line}`: "),
        (Some(path), None) => format!("`{path}`: "),
        _ => String::new(),
    }
}
