//! Catalogue entries of the `spaces` router area (`router/spaces.rs`).
//!
//! Space listing filters results to the caller's readable projects via `scoped_bot::caller_projects`.
//! Space creation, deletion and preset scaffolding require workspace administration (`WorkspaceAdmin`).
//! Space updates, mounts and cross-entity links span workspace spaces (`Workspace`) and enforce
//! secondary `scoped_bot::ensure_bot_level` checks on every referenced space.

use crate::catalogue::types::dsl::{
    Admin, Delete, Destructive, Entry, Filtered, Get, Patch, Post, Read, Workspace, WorkspaceAdmin, Write, bot,
};

#[rustfmt::skip]
pub static ENTRIES: &[Entry] = &[
    bot("spaces.spaces.read/list", Get, "/api/v1/workspaces/{workspace_id}/spaces", Filtered, Read).no_plugin(),
    bot("spaces.spaces.create", Post, "/api/v1/workspaces/{workspace_id}/spaces", WorkspaceAdmin, Admin).no_plugin(),
    bot("spaces.spaces.create/apply_preset", Post, "/api/v1/workspaces/{workspace_id}/spaces/apply-preset", WorkspaceAdmin, Admin).no_plugin(),
    bot("spaces.spaces.update", Patch, "/api/v1/workspaces/{workspace_id}/spaces/{space_id}", Workspace, Write).no_plugin(),
    bot("spaces.spaces.delete", Delete, "/api/v1/workspaces/{workspace_id}/spaces/{space_id}", WorkspaceAdmin, Admin).no_plugin(),
    bot("spaces.mounts.create", Post, "/api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts", Workspace, Write).no_plugin(),
    bot("spaces.mounts.update", Patch, "/api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts/{mount_id}", Workspace, Write).no_plugin(),
    bot("spaces.mounts.delete", Delete, "/api/v1/workspaces/{workspace_id}/spaces/{space_id}/mounts/{mount_id}", Workspace, Destructive).no_plugin(),
    bot("spaces.links.read/list", Get, "/api/v1/workspaces/{workspace_id}/links", Workspace, Read).no_plugin(),
    bot("spaces.links.create", Post, "/api/v1/workspaces/{workspace_id}/links", Workspace, Write).no_plugin(),
    bot("spaces.links.delete", Delete, "/api/v1/workspaces/{workspace_id}/links/{link_id}", Workspace, Destructive).no_plugin(),
];

#[cfg(test)]
mod tests {
    use super::ENTRIES;
    use crate::catalogue::bot_class_counts;
    use std::collections::BTreeMap;

    /// The count per class is part of the review of a change to this area's table.
    #[test]
    fn the_classes_of_the_area() {
        assert_eq!(
            bot_class_counts(ENTRIES),
            BTreeMap::from([("admin", 3), ("filtered", 1), ("refused", 7)]),
            "the classes of the spaces routes changed"
        );
    }
}
