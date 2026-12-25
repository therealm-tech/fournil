use domain::ports::artifacts::MockArtifactStore;
use serde_json::json;

use super::*;

const SESSION: &str = "5f1c2a9e-0d4b-4c7e-9a31-2b6f8e4d1c07";

fn message(at: &str, message: &serde_json::Value) -> serde_json::Value {
    json!({"type": "message", "id": "e1", "parentId": null, "timestamp": at, "message": message})
}

fn session_lines() -> Vec<String> {
    [
        json!({"type": "session", "version": 3, "id": SESSION, "cwd": "/runs/r1/workspace"}),
        message("2026-12-13T10:00:00Z", &json!({"role": "system", "content": "You implement…"})),
        message("2026-12-13T10:00:00Z", &json!({"role": "user", "content": "Add a --json flag"})),
        message("2026-12-13T10:00:05Z", &json!({"role": "assistant", "content": [
            {"type": "thinking", "thinking": "hmm"},
            {"type": "text", "text": "I will read the CLI first."},
            {"type": "toolCall", "id": "call_1", "name": "bash", "arguments": {"command": "cargo test\necho done"}},
        ]})),
        message("2026-12-13T10:00:09Z", &json!({"role": "toolResult", "toolCallId": "call_1", "toolName": "bash", "isError": false,
            "content": [{"type": "text", "text": "running 3 tests\ntest result: ok"}],
        })),
        json!({"type": "compaction", "summary": "Adding a flag"}),
    ]
    .iter()
    .map(|l| format!("{l}\n"))
    .collect()
}

/// A store whose file reads as `text`, `part` bytes at a time.
fn store_with(text: String, part: usize) -> MockArtifactStore {
    let mut store = MockArtifactStore::new();
    store.expect_read_state().returning(move |_, _, from| {
        let from = usize::try_from(from).unwrap();
        let rest = text.as_bytes().get(from..).unwrap_or_default();
        let read = rest[..rest.len().min(part)].to_vec();
        Box::pin(std::future::ready(Ok(read)))
    });
    store
}

fn transcript_with(lines: &[String]) -> Transcript<MockArtifactStore> {
    let store = store_with(lines.concat(), usize::MAX);
    Transcript::new(store, RunId("r1".into()), "session.jsonl".into())
}

#[tokio::test]
async fn maps_the_input_the_agent_text_a_tool_call_and_its_result() {
    let mut transcript = transcript_with(&session_lines());

    let entries = transcript.read_new().await.unwrap();

    let kinds: Vec<_> = entries
        .iter()
        .map(|e| serde_json::to_value(&e.kind).unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            json!("input"),
            json!("agent"),
            json!("tool_call"),
            json!("tool_result")
        ]
    );
    assert_eq!(
        entries.iter().map(|e| e.index).collect::<Vec<_>>(),
        [0, 1, 2, 3]
    );
}

#[tokio::test]
async fn shows_what_a_tool_was_called_on_and_keeps_its_input_for_later() {
    let mut transcript = transcript_with(&session_lines());

    let entries = transcript.read_new().await.unwrap();

    let call = &entries[2];
    assert_eq!(call.tool.as_deref(), Some("bash"));
    assert_eq!(call.text, "cargo test");
    assert!(call.detail.as_deref().unwrap().contains("echo done"));
}

#[tokio::test]
async fn names_the_tool_a_result_answers() {
    let mut transcript = transcript_with(&session_lines());

    let entries = transcript.read_new().await.unwrap();

    let result = &entries[3];
    assert_eq!(result.tool.as_deref(), Some("bash"));
    assert_eq!(result.text, "running 3 tests");
    assert_eq!(
        result.detail.as_deref(),
        Some("running 3 tests\ntest result: ok")
    );
}

#[tokio::test]
async fn keeps_markup_in_what_the_agent_wrote_as_text() {
    let line = message(
        "2026-12-13T10:00:05Z",
        &json!({"role": "assistant", "content": [{"type": "text", "text": "<script>alert(1)</script>"}]}),
    );
    let mut transcript = transcript_with(&[format!("{line}\n")]);

    let entries = transcript.read_new().await.unwrap();

    assert_eq!(entries[0].text, "<script>alert(1)</script>");
}

#[tokio::test]
async fn reads_only_the_entries_appended_since_the_last_read_and_numbers_them_on() {
    let lines = session_lines();
    let mut transcript = transcript_with(&lines[..4]);
    transcript.read_new().await.unwrap();
    transcript.artifacts = store_with(lines[..5].concat(), usize::MAX);

    let entries = transcript.read_new().await.unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].index, 3);
    assert_eq!(entries[0].tool.as_deref(), Some("bash"));
}

#[tokio::test]
async fn waits_for_the_end_of_a_partial_last_line() {
    let lines = session_lines();
    let mut transcript = transcript_with(&[lines[2].clone(), lines[3][..30].to_owned()]);

    let entries = transcript.read_new().await.unwrap();

    assert_eq!(entries.len(), 1);
}

#[tokio::test]
async fn reads_a_line_whose_end_comes_later() {
    let lines = session_lines();
    let mut transcript = transcript_with(&[lines[2].clone(), lines[3][..30].to_owned()]);
    transcript.read_new().await.unwrap();
    transcript.artifacts = store_with(lines[2..4].concat(), usize::MAX);

    let entries = transcript.read_new().await.unwrap();

    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].text, "cargo test");
}

#[tokio::test]
async fn reads_lines_the_store_hands_over_in_pieces() {
    let store = store_with(session_lines().concat(), 7);
    let mut transcript = Transcript::new(store, RunId("r1".into()), "session.jsonl".into());

    let entries = transcript.read_new().await.unwrap();

    assert_eq!(entries.len(), 4);
}

#[tokio::test]
async fn skips_a_line_too_long_to_parse_and_reads_the_next_ones() {
    let long = format!("\"{}\"\n", "x".repeat(MAX_LINE));
    let text = long + &session_lines().concat();
    let store = store_with(text, 1024 * 1024);
    let mut transcript = Transcript::new(store, RunId("r1".into()), "session.jsonl".into());

    let entries = transcript.read_new().await.unwrap();

    assert_eq!(entries.len(), 4);
    assert_eq!(transcript.partial.len(), 0);
}

#[tokio::test]
async fn returns_what_it_read_before_a_failure_on_the_next_read() {
    let lines = session_lines();
    let mut transcript = transcript_with(&[]);
    let (first, rest) = (lines[..3].concat(), lines[3..].concat());
    let end = first.len() as u64;
    let mut failing = MockArtifactStore::new();
    failing.expect_read_state().returning(move |_, _, from| {
        let read = if from == 0 {
            Ok(first.clone().into_bytes())
        } else {
            Err(domain::ports::PortError::Transient("gone".into()))
        };
        Box::pin(std::future::ready(read))
    });
    transcript.artifacts = failing;
    assert!(transcript.read_new().await.is_err());
    let mut back = MockArtifactStore::new();
    back.expect_read_state().returning(move |_, _, from| {
        let read = if from == end {
            rest.clone()
        } else {
            String::new()
        };
        Box::pin(std::future::ready(Ok(read.into_bytes())))
    });
    transcript.artifacts = back;

    let entries = transcript.read_new().await.unwrap();

    assert_eq!(entries.len(), 4);
}

#[test]
fn finds_the_transcript_of_a_session_in_the_engine_state() {
    let file = PathBuf::from(format!(
        "sessions/--runs-r1-workspace--/2026-12-13T10-00-00-000Z_{SESSION}.jsonl"
    ));
    let files = vec!["sessions/w/t_other.jsonl".into(), file.clone()];

    let found = locate(files, SESSION);

    assert_eq!(found, Some(file));
}

#[test]
fn looks_nowhere_for_a_session_id_that_names_a_path() {
    let files = vec!["sessions/w/t_../../etc/passwd.jsonl".into()];

    let found = locate(files, "../../etc/passwd");

    assert_eq!(found, None);
}
