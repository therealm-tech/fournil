use super::*;

fn variants(role: Role) -> Vec<Value> {
    schema(role)["anyOf"].as_array().unwrap().clone()
}

#[test]
fn offers_the_reviewer_its_three_verdicts() {
    let outcomes: Vec<_> = variants(Role::Reviewer)
        .iter()
        .map(|v| v["properties"]["outcome"]["enum"][0].clone())
        .collect();

    assert_eq!(
        outcomes,
        ["approve", "request_changes", "needs_human"].map(Value::from)
    );
}

#[test]
fn requires_of_each_author_outcome_the_field_it_is_read_with() {
    let required: Vec<_> = variants(Role::Author)
        .iter()
        .map(|v| v["required"].clone())
        .collect();

    assert_eq!(
        required,
        [
            json!(["outcome", "summary"]),
            json!(["outcome", "questions"]),
            json!(["outcome", "reason"]),
            json!(["outcome", "reason"]),
            json!(["outcome", "reason"]),
        ]
    );
}

#[test]
fn asks_the_releaser_for_a_note_whose_lines_cite_pull_requests() {
    let [done, failed] = [0, 1].map(|i| variants(Role::Releaser)[i].clone());

    let section = &done["properties"]["note"]["properties"]["sections"]["items"];
    assert_eq!(done["required"], json!(["outcome", "note"]));
    assert_eq!(failed["required"], json!(["outcome", "reason"]));
    assert_eq!(
        section["properties"]["section"]["enum"],
        json!([
            "breaking_changes",
            "features",
            "fixes",
            "dependencies",
            "other"
        ])
    );
    assert_eq!(
        section["properties"]["lines"]["items"]["required"],
        json!(["text", "pull_requests"])
    );
}

#[test]
fn ends_the_system_prompt_with_the_role_s_schema() {
    let system = system(Role::SpecCheck, false);

    assert!(system.ends_with(&schema(Role::SpecCheck).to_string()));
}
