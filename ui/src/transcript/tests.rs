use std::io::Write;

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

fn transcript_with(lines: &[String]) -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("session.jsonl");
    std::fs::write(&path, lines.concat()).unwrap();
    (dir, path)
}

#[test]
fn maps_the_input_the_agent_text_a_tool_call_and_its_result() {
    let (_dir, path) = transcript_with(&session_lines());

    let entries = TranscriptFile::new(path).read_new().unwrap();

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

#[test]
fn shows_what_a_tool_was_called_on_and_keeps_its_input_for_later() {
    let (_dir, path) = transcript_with(&session_lines());

    let entries = TranscriptFile::new(path).read_new().unwrap();

    let call = &entries[2];
    assert_eq!(call.tool.as_deref(), Some("bash"));
    assert_eq!(call.text, "cargo test");
    assert!(call.detail.as_deref().unwrap().contains("echo done"));
}

#[test]
fn names_the_tool_a_result_answers() {
    let (_dir, path) = transcript_with(&session_lines());

    let entries = TranscriptFile::new(path).read_new().unwrap();

    let result = &entries[3];
    assert_eq!(result.tool.as_deref(), Some("bash"));
    assert_eq!(result.text, "running 3 tests");
    assert_eq!(
        result.detail.as_deref(),
        Some("running 3 tests\ntest result: ok")
    );
}

#[test]
fn keeps_markup_in_what_the_agent_wrote_as_text() {
    let line = message(
        "2026-12-13T10:00:05Z",
        &json!({"role": "assistant", "content": [{"type": "text", "text": "<script>alert(1)</script>"}]}),
    );
    let (_dir, path) = transcript_with(&[format!("{line}\n")]);

    let entries = TranscriptFile::new(path).read_new().unwrap();

    assert_eq!(entries[0].text, "<script>alert(1)</script>");
}

#[test]
fn reads_only_the_entries_appended_since_the_last_read_and_numbers_them_on() {
    let lines = session_lines();
    let (_dir, path) = transcript_with(&lines[..4]);
    let mut file = TranscriptFile::new(path.clone());
    file.read_new().unwrap();
    let mut appended = std::fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap();
    appended.write_all(lines[4].as_bytes()).unwrap();

    let entries = file.read_new().unwrap();

    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].index, 3);
    assert_eq!(entries[0].tool.as_deref(), Some("bash"));
}

#[test]
fn waits_for_the_end_of_a_partial_last_line() {
    let lines = session_lines();
    let (_dir, path) = transcript_with(&[lines[2].clone(), lines[3][..30].to_owned()]);
    let mut file = TranscriptFile::new(path);

    let entries = file.read_new().unwrap();

    assert_eq!(entries.len(), 1);
}

#[test]
fn finds_the_transcript_of_a_session_in_the_engine_state() {
    let dir = tempfile::tempdir().unwrap();
    let workspace = dir.path().join("sessions/--runs-r1-workspace--");
    std::fs::create_dir_all(&workspace).unwrap();
    let file = workspace.join(format!("2026-12-13T10-00-00-000Z_{SESSION}.jsonl"));
    std::fs::write(&file, "").unwrap();

    let found = locate(dir.path(), SESSION).unwrap();

    assert_eq!(found, Some(file));
}

#[test]
fn looks_nowhere_for_a_session_id_that_names_a_path() {
    let dir = tempfile::tempdir().unwrap();

    let found = locate(dir.path(), "../../etc/passwd").unwrap();

    assert_eq!(found, None);
}
