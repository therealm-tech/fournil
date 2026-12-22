//! Keeps the table of grants on the documentation site in step with the grants of each role.

use std::collections::BTreeMap;

use domain::config::Component;

use super::grants;

const PAGE: &str = include_str!("../../../docs/src/content/docs/architecture/components.md");

type Grants = BTreeMap<Component, BTreeMap<String, String>>;

fn cells(line: &str) -> Vec<&str> {
    let line = line.trim().trim_start_matches('|').trim_end_matches('|');
    line.split('|').map(str::trim).collect()
}

/// The components a header cell names, each in backticks.
fn components(cell: &str) -> Vec<Component> {
    cell.split('`')
        .skip(1)
        .step_by(2)
        .map(|name| {
            Component::ALL
                .into_iter()
                .find(|c| c.name() == name)
                .unwrap_or_else(|| panic!("`{name}` is no component"))
        })
        .collect()
}

/// The grants the table under "Database roles" lists.
fn documented(page: &str) -> Grants {
    let section = page
        .split_once("### Database roles")
        .expect("the page has a section on the database roles")
        .1;
    let mut rows = section.lines().filter(|line| line.starts_with("| "));
    let header = rows.next().expect("the table has a header");
    let columns = cells(header)
        .into_iter()
        .skip(1)
        .map(components)
        .collect::<Vec<_>>();
    let mut grants = Grants::new();
    for row in rows.filter(|row| row.starts_with("| `")) {
        let cells = cells(row);
        let table = cells[0].trim_matches('`').to_owned();
        for (column, privileges) in columns.iter().zip(&cells[1..]) {
            for component in column {
                if !privileges.is_empty() {
                    grants
                        .entry(*component)
                        .or_default()
                        .insert(table.clone(), (*privileges).to_owned());
                }
            }
        }
    }
    grants
}

fn granted() -> Grants {
    Component::ALL
        .into_iter()
        .map(|component| {
            let tables = grants(component)
                .iter()
                .map(|grant| (grant.table.to_owned(), grant.privileges.to_owned()))
                .collect();
            (component, tables)
        })
        .collect()
}

#[test]
fn the_page_lists_the_grants_of_every_role() {
    let page = documented(PAGE);

    assert_eq!(
        page,
        granted(),
        "docs/src/content/docs/architecture/components.md and store-postgres/src/roles.rs differ"
    );
}
