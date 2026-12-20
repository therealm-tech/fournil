//! Keeps the command-line reference of the documentation site in step with the variables the
//! commands read.

use std::collections::BTreeSet;

use clap::CommandFactory;

use crate::Cli;

const REFERENCE: &str = include_str!("../../docs/src/content/docs/reference/command-line.md");

fn variables(command: &clap::Command) -> BTreeSet<String> {
    command
        .get_arguments()
        .filter_map(clap::Arg::get_env)
        .map(|name| name.to_string_lossy().into_owned())
        .chain(command.get_subcommands().flat_map(variables))
        .collect()
}

/// The variables the reference documents: the first cell of its table rows, in backticks.
fn documented(page: &str) -> BTreeSet<String> {
    page.lines()
        .filter_map(|line| line.trim().strip_prefix("| `FOURNIL_"))
        .filter_map(|cell| {
            cell.split_once('`')
                .map(|(rest, _)| format!("FOURNIL_{rest}"))
        })
        .collect()
}

#[test]
fn the_reference_documents_every_variable_the_commands_read() {
    let read = variables(&Cli::command());

    let missing = read
        .difference(&documented(REFERENCE))
        .cloned()
        .collect::<Vec<_>>();

    assert!(
        missing.is_empty(),
        "docs/src/content/docs/reference/command-line.md lacks {missing:?}"
    );
}

#[test]
fn the_reference_documents_no_variable_the_commands_do_not_read() {
    let read = variables(&Cli::command());

    let unknown = documented(REFERENCE)
        .into_iter()
        .filter(|name| !read.contains(name))
        .collect::<Vec<_>>();

    assert!(
        unknown.is_empty(),
        "docs/src/content/docs/reference/command-line.md documents {unknown:?}, which no command reads"
    );
}
