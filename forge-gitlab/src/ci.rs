use domain::ports::forge::CiStatus;

use crate::model::Pipeline;

/// How much of a failing job's log the author gets back: its end, where the failure is.
const LOG_TAIL_LINES: usize = 200;

/// A pipeline's status folded into fournil's. A pipeline waiting on a manual job is still
/// pending: nothing has passed yet. A canceled one did not pass either.
#[must_use]
pub fn status(pipeline: &Pipeline) -> CiStatus {
    match pipeline.status.as_str() {
        "success" => CiStatus::Green,
        "failed" | "canceled" | "canceling" => CiStatus::Red,
        "skipped" => CiStatus::None,
        _ => CiStatus::Pending {
            since: pipeline.created_at,
        },
    }
}

/// The end of a job log as a person reads it in GitLab's page: no ANSI colour codes, no
/// section markers, and each line as its last carriage return left it.
#[must_use]
pub fn log_tail(log: &str) -> String {
    let plain = strip_escapes(log);
    let lines: Vec<&str> = plain
        .lines()
        .map(|line| {
            line.rsplit('\r')
                .find(|part| !part.is_empty())
                .unwrap_or("")
        })
        .filter(|line| !line.starts_with("section_start:") && !line.starts_with("section_end:"))
        .collect();
    lines[lines.len().saturating_sub(LOG_TAIL_LINES)..].join("\n")
}

/// Removes the ANSI control sequences, `ESC [ … final byte`.
fn strip_escapes(log: &str) -> String {
    let mut out = String::with_capacity(log.len());
    let mut chars = log.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if ('\u{40}'..='\u{7e}').contains(&c) {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pipeline(status: &str) -> Pipeline {
        Pipeline {
            id: 1,
            project_id: None,
            sha: "abc".into(),
            git_ref: None,
            status: status.into(),
            source: None,
            created_at: "2026-12-01T10:00:00Z".parse().unwrap(),
        }
    }

    #[test]
    fn folds_every_pipeline_status_into_ci_status() {
        let pending = CiStatus::Pending {
            since: "2026-12-01T10:00:00Z".parse().unwrap(),
        };
        let cases = [
            ("success", CiStatus::Green),
            ("failed", CiStatus::Red),
            ("canceled", CiStatus::Red),
            ("skipped", CiStatus::None),
            ("running", pending),
            ("manual", pending),
            ("created", pending),
        ];

        for (gitlab, expected) in cases {
            let folded = status(&pipeline(gitlab));

            assert_eq!(folded, expected, "{gitlab}");
        }
    }

    #[test]
    fn cleans_a_job_log_as_gitlab_displays_it() {
        let log = "section_start:1765:step_script\r\u{1b}[0K\u{1b}[32;1m$ pytest\u{1b}[0;m\n\
                   collecting\rcollected 3 items\n\
                   \u{1b}[31mFAILED\u{1b}[0m tests/test_cli.py::test_hello\n\
                   section_end:1765:step_script\r\u{1b}[0K\n";

        let tail = log_tail(log);

        assert_eq!(
            tail,
            "$ pytest\ncollected 3 items\nFAILED tests/test_cli.py::test_hello"
        );
    }

    #[test]
    fn keeps_only_the_end_of_a_long_log() {
        let log = (1..=500)
            .map(|n| format!("line {n}"))
            .collect::<Vec<_>>()
            .join("\n");

        let tail = log_tail(&log);

        assert_eq!(tail.lines().count(), LOG_TAIL_LINES);
        assert!(tail.ends_with("line 500"));
    }
}
