//! The comments fournil posts on an issue. Each carries a hidden marker, so fournil finds its
//! own question again after a restart and never takes its own words for a reply.

use std::fmt::Write as _;

use domain::run::{Manifest, RunId};
use domain::ticket::{COMMENT_MARKER as MARKER, Comment};

/// How far behind fournil's clock the forge's may be: a question dated before the run's end would
/// never be found, and be asked again at each pass.
const CLOCK_DRIFT: jiff::SignedDuration = jiff::SignedDuration::from_mins(5);

fn question_marker(run: &RunId) -> String {
    format!("{MARKER}question run={run} -->")
}

#[must_use]
pub fn question(contact: &str, questions: &[String], run: &RunId) -> String {
    let mut body = format!("@{contact} before going on, fournil needs your answers:\n\n");
    for (n, question) in (1..).zip(questions) {
        let _ = writeln!(body, "{n}. {question}");
    }
    body.push_str("\nReply in a comment on this issue. Only a maintainer's reply counts.\n");
    body.push_str(&question_marker(run));
    body
}

#[must_use]
pub fn reminder(contact: &str) -> String {
    format!(
        "@{contact} the questions above are still waiting for your answers. Only a maintainer's reply counts.\n{MARKER}reminder -->"
    )
}

#[must_use]
pub fn closing() -> String {
    format!("Closed: the questions above stayed unanswered.\n{MARKER}closing -->")
}

#[must_use]
pub fn needs_human(reason: &str) -> String {
    format!(
        "fournil stopped: {reason}. Set `fournil::ready` again to start over.\n{MARKER}needs-human -->"
    )
}

#[must_use]
pub fn is_fournils(comment: &Comment) -> bool {
    comment.body.contains(MARKER)
}

/// The comment that asked the questions of `run`. The first one wins: a copy posted later
/// cannot move the point after which replies count. Nor can one edited into a comment from before
/// the run ended, which would turn what maintainers wrote before the question into answers.
#[must_use]
pub fn find_question<'a>(comments: &'a [Comment], run: &Manifest) -> Option<&'a Comment> {
    let marker = question_marker(&run.run);
    let asked_from = run
        .ended_at
        .map_or(run.started_at, |ended| ended - CLOCK_DRIFT)
        .max(run.started_at);
    comments
        .iter()
        .filter(|c| c.created_at >= asked_from && c.body.contains(&marker))
        .min_by_key(|c| c.created_at)
}

/// When the questions were last brought up: the latest reminder after `question`, or the
/// question itself.
#[must_use]
pub fn last_recall(comments: &[Comment], question: &Comment) -> jiff::Timestamp {
    let marker = format!("{MARKER}reminder -->");
    comments
        .iter()
        .filter(|c| c.created_at > question.created_at && c.body.contains(&marker))
        .map(|c| c.created_at)
        .max()
        .unwrap_or(question.created_at)
}

#[cfg(test)]
mod tests {
    use domain::ticket::{Access, Account};

    use super::*;

    fn comment(id: u64, minute: i8, body: String) -> Comment {
        Comment {
            id,
            author: Account {
                login: "fournil-bot".into(),
                access: Access::Write,
            },
            body,
            created_at: jiff::civil::date(2026, 12, 13)
                .at(10, minute, 0, 0)
                .to_zoned_datetime(jiff::tz::TimeZone::UTC)
                .unwrap()
                .timestamp(),
        }
    }

    #[test]
    fn asks_the_questions_as_a_numbered_list_mentioning_whom_it_asks() {
        let questions = ["Which currency?".to_owned(), "Rounded how?".to_owned()];

        let body = question("ada", &questions, &RunId("r1".into()));

        assert!(body.starts_with("@ada "));
        assert!(body.contains("1. Which currency?\n2. Rounded how?\n"));
    }

    #[test]
    fn recalls_the_latest_reminder_after_the_question() {
        let comments = [
            comment(1, 0, reminder("ada")),
            comment(2, 1, question("ada", &[], &RunId("r1".into()))),
            comment(3, 2, reminder("ada")),
            comment(4, 3, reminder("ada")),
        ];

        let recalled = last_recall(&comments, &comments[1]);

        assert_eq!(recalled, comments[3].created_at);
    }

    #[test]
    fn recalls_the_question_itself_before_any_reminder() {
        let comments = [comment(1, 0, question("ada", &[], &RunId("r1".into())))];

        let recalled = last_recall(&comments, &comments[0]);

        assert_eq!(recalled, comments[0].created_at);
    }

    #[test]
    fn knows_its_own_comments() {
        let comments = [
            comment(1, 0, needs_human("attempts spent")),
            comment(2, 0, closing()),
            comment(3, 0, "In euros.".into()),
        ];

        let own = comments.each_ref().map(is_fournils);

        assert_eq!(own, [true, true, false]);
    }
}
