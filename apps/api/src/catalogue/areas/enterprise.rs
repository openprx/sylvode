//! Catalogue entries of the `enterprise` router area (`router/enterprise.rs`).

use crate::catalogue::types::dsl::{
    Admin, Delete, Destructive, Entry, Get, Own, Patch, Post, Public, Put, Read, Secret, WorkspaceAdmin, Write, bot,
    console,
};

#[rustfmt::skip]
pub static ENTRIES: &[Entry] = &[
    console("account.me.read/timezone", Get, "/api/v1/users/me/timezone", Own, Read).no_plugin(),
    console("account.me.update/timezone", Patch, "/api/v1/users/me/timezone", Own, Write).no_plugin(),
    bot("enterprise.global_settings.read", Get, "/api/v1/workspaces/{workspace_id}/settings/global", WorkspaceAdmin, Read).no_plugin(),
    bot("enterprise.global_settings.update", Patch, "/api/v1/workspaces/{workspace_id}/settings/global", WorkspaceAdmin, Admin).no_plugin(),
    bot("enterprise.exchange_rates.read", Get, "/api/v1/workspaces/{workspace_id}/exchange-rates", WorkspaceAdmin, Read).no_plugin(),
    bot("enterprise.exchange_rates.update", Put, "/api/v1/workspaces/{workspace_id}/exchange-rates", WorkspaceAdmin, Admin).no_plugin(),
    bot("enterprise.exchange_rates.delete", Delete, "/api/v1/workspaces/{workspace_id}/exchange-rates/{rate_id}", WorkspaceAdmin, Admin).no_plugin(),
    bot("enterprise.sso_providers.read", Get, "/api/v1/workspaces/{workspace_id}/sso/providers", WorkspaceAdmin, Admin).no_plugin(),
    bot("enterprise.sso_providers.create", Post, "/api/v1/workspaces/{workspace_id}/sso/providers", WorkspaceAdmin, Admin).no_plugin(),
    bot("enterprise.sso_providers.update", Patch, "/api/v1/workspaces/{workspace_id}/sso/providers/{provider_id}", WorkspaceAdmin, Admin).no_plugin(),
    bot("enterprise.sso_providers.delete", Delete, "/api/v1/workspaces/{workspace_id}/sso/providers/{provider_id}", WorkspaceAdmin, Admin).no_plugin(),
    bot("enterprise.sso_deprovision.revoke", Post, "/api/v1/workspaces/{workspace_id}/sso/deprovision/{user_id}", WorkspaceAdmin, Admin).no_plugin(),
    console("enterprise.sso_discovery.read", Get, "/api/v1/sso/workspaces/{ws_slug}/providers", Public, Read).no_plugin(),
    console("enterprise.sso_login.create/start", Post, "/api/v1/sso/{provider_id}/start", Public, Secret).no_plugin(),
    console("enterprise.sso_login.create/callback", Post, "/api/v1/sso/{provider_id}/callback", Public, Secret).no_plugin(),
    bot("enterprise.gdpr_requests.read", Get, "/api/v1/workspaces/{workspace_id}/gdpr/requests", WorkspaceAdmin, Read).no_plugin(),
    bot("enterprise.gdpr_export.export", Post, "/api/v1/workspaces/{workspace_id}/gdpr/export", WorkspaceAdmin, Admin).no_plugin(),
    bot("enterprise.gdpr_erasure.purge", Post, "/api/v1/workspaces/{workspace_id}/gdpr/erasure", WorkspaceAdmin, Destructive).no_plugin(),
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
            BTreeMap::from([("admin", 13)]),
            "the classes of the enterprise routes changed"
        );
    }
}
