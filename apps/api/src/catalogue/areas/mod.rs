//! One table of catalogue entries per router file; see `catalogue/mod.rs`.

mod alerts;
mod auth_workspace;
mod catalogue;
mod drafts;
mod enterprise;
mod extensions;
mod flow;
mod forms;
mod governance;
mod integrations;
mod issues;
mod layouts;
mod nav;
mod packages;
mod planning;
mod projects;
mod site;
mod spaces;
mod system;
mod uploads;

use super::types::Entry;

/// Every area's table. A route belongs to the file named like its router file (`system` holds the
/// routes of `router/mod.rs`).
pub static TABLES: &[&[Entry]] = &[
    alerts::ENTRIES,
    auth_workspace::ENTRIES,
    catalogue::ENTRIES,
    drafts::ENTRIES,
    enterprise::ENTRIES,
    extensions::ENTRIES,
    flow::ENTRIES,
    forms::ENTRIES,
    governance::ENTRIES,
    integrations::ENTRIES,
    issues::ENTRIES,
    layouts::ENTRIES,
    nav::ENTRIES,
    packages::ENTRIES,
    planning::ENTRIES,
    projects::ENTRIES,
    site::ENTRIES,
    spaces::ENTRIES,
    system::ENTRIES,
    uploads::ENTRIES,
];
