//! What the tests of several modules build alike.

use std::path::Path;

use domain::config::OperatorConfig;

/// The smallest configuration fournil reads: no forge, no project, and `database_url`.
pub fn minimal_config(state_dir: &Path, database_url: &str) -> String {
    format!(
        "state_dir = {state_dir:?}\nprojects = []\nforges = {{}}\n[database]\nurl = {database_url:?}\n[roles]\nspec_check = {{ model = \"m\" }}\nauthor = {{ model = \"m\" }}\nreviewer = {{ model = \"m\" }}\n[budgets]\nper_ticket = 1.0\n"
    )
}

pub fn parse(text: &str) -> OperatorConfig {
    toml::from_str(text).unwrap()
}
