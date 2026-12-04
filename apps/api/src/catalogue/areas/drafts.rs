//! Catalogue entries of the `drafts` router area (`router/drafts.rs`).
//!
//! Creating and reading are open to bots in the draft's project. Approving and rejecting are
//! console only: they sit behind the user-session layer, so a bot token or a connected
//! application never reaches them, and the handler asks for a workspace owner or administrator.
//! Both share the `approve` capability. Withdrawing is for the author of a draft, a bot or a person,
//! and is exempt from the write-approval gate.

use crate::catalogue::types::dsl::{
    Admin, Destructive, Entry, Filtered, Find, Get, Own, Post, Project, Read, Workspace, WorkspaceAdmin, Write, bot,
    console,
};

#[rustfmt::skip]
pub static ENTRIES: &[Entry] = &[
    bot("drafts.drafts.create", Post, "/api/v1/drafts", Project(Find::Body), Write).exempt("a draft is already an approval request"),
    bot("drafts.drafts.update/withdraw", Post, "/api/v1/drafts/{id}/withdraw", Own, Write).exempt("a withdrawal must never wait for approval itself"),
    bot("drafts.drafts.read", Get, "/api/v1/drafts/{id}", Project(Find::Table("artefact_drafts", "id")), Read),
    bot("drafts.drafts.read/list", Get, "/api/v1/drafts", Filtered, Read),
    console("drafts.drafts.approve", Post, "/api/v1/drafts/{id}/approve", WorkspaceAdmin, Admin),
    console("drafts.drafts.approve/reject", Post, "/api/v1/drafts/{id}/reject", WorkspaceAdmin, Admin),
    bot("drafts.assemblies.read/list", Get, "/api/v1/workspaces/{workspace_id}/assemblies", Workspace, Read).no_plugin(),
    bot("drafts.assemblies.create", Post, "/api/v1/workspaces/{workspace_id}/assemblies/propose", Workspace, Write).no_plugin().exempt("an assembly proposal is already a pending draft awaiting admin commit"),
    bot("drafts.assemblies.commit", Post, "/api/v1/workspaces/{workspace_id}/assemblies/{draft_id}/commit", WorkspaceAdmin, Destructive).no_plugin(),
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
            BTreeMap::from([
                ("admin", 1),
                ("filtered", 1),
                ("own resource", 1),
                ("project-resolved", 2),
                ("refused", 2)
            ]),
            "the classes of the drafts routes changed"
        );
    }
}
