//! What the tests of several modules build alike.

use std::path::Path;

use domain::config::OperatorConfig;

/// The smallest configuration fournil reads: no forge, no project, and `database_url`. Its
/// budget counts tokens, which a model with no price allows.
pub fn minimal_config(state_dir: &Path, database_url: &str) -> String {
    format!(
        "state_dir = {state_dir:?}\nprojects = []\nforges = {{}}\n[database]\nurl = {database_url:?}\n[roles]\nspec_check = {{ model = \"m\" }}\nauthor = {{ model = \"m\" }}\nreviewer = {{ model = \"m\" }}\n[budgets]\nunit = \"tokens\"\nper_ticket = 100000\nper_release = 100000\n"
    )
}

pub fn parse(text: &str) -> OperatorConfig {
    toml::from_str(text).unwrap()
}
