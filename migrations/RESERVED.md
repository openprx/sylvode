# Reserved migration numbers (low-code programme)

`apps/api/build.rs` embeds every `migrations/*.sql` file in name order, so an empty or placeholder `.sql`
file would be applied and recorded. These numbers are therefore reserved here and no file exists for them
until the owning batch adds the real migration.

| Number | Purpose |
|---|---|
| 0128 | retire_reader_floor (landed: drops `flow_runtime_readers` and `flow_runtime_capabilities.minimum_reader_version`; sorts below 0144-0147, the runner applies unrecorded files in name order) |
| 0129 | retired, never used (no migration file; stored identifier rename is 0158) |
| 0133 | catalogue ids and old-plugin containment (landed with L1.1; the grant tables are 0138) |
| 0134 | packages (added: `0134_packages.sql`) |
| 0135 | layouts (added: `0135_layouts.sql`) |
| 0136 | form schema v2 (added: `0136_form_schema_v2.sql`) |
| 0137 | sites (added: `0137_sites.sql`) |
| 0138 | installations (added: `0138_installations.sql`) |
| 0139 | drafts (added: `0139_artefact_drafts.sql`) |
| 0140 | navigation (added: `0140_nav.sql`) |
| 0141 | drop `scenario_templates` (added: `0141_drop_scenario_templates.sql`) |
| 0142 | cap_record_titles (landed) |
| 0143 | change_hints_narrow (landed: work_items hint trigger WHEN, lock_timeout 2s) |
| 0144 | drop_project_type_default_connectors (landed) |
| 0145 | site_published_at (landed: `sites.published_at`) |
| 0146 | drop_flow_capability_rollouts (landed; 0126 is an existing file) |
| 0147 | installation_site (`installations.site_id`, the site holding an installation's pages) |
| 0148 | change_hints_work_item_insert (work_items AFTER INSERT hint trigger) |
| 0149 | flow_workspace_scope_naming (landed: scope kind `legacy_managed` -> `workspace`, `flow_ensure_legacy_scope` -> `flow_ensure_workspace_scope`, column `scope_native_legacy` -> `workspace_editor_initialization`) |
| 0150 | package_upload_drafts (added: `0150_package_upload_drafts.sql`; draft kind `package_upload`, nullable `artefact_drafts.project_id`, table `package_upload_blobs`) |
| 0152 | package_index (added: `0152_package_index.sql`; M15-3: `publisher_keys.origin`, `packages.origin`, tables `package_index_cache`, `workspace_index_sources`, `package_index_events`, installation disabled reason `index_revoked`; the contract's 0150 was taken) |
| 0153 | package_upload_draft_hints (added: `0153_package_upload_draft_hints.sql`; `sv_hint_draft` names the bot of a project-less draft and sends nothing for a person's) |
| 0151 | extension_invocation_calls (added: `0151_extension_invocation_calls.sql`; per-call plugin audit table and `extension_invocations.read_calls`; design M10 §3.6, which names 0150) |
| 0154 | artefact_draft_source (added: `0154_artefact_draft_source.sql`; M14-4: nullable `artefact_drafts.source` with the plugin installation, generation and package key of a draft written by a plugin call) |
| 0155 | form_record_secrets (added: `0155_form_record_secrets.sql`; M18 S1: tables `form_record_secrets` (AES-256-GCM envelopes of `secret` field values) and the append-only `form_secret_audit`; any other batch takes 0156+) |
| 0156 | installation_preview_digest (added: `0156_installation_preview_digest.sql`; M17: `installation_generations.request_digest` and `approved_digest`, the install preview digest that binds a request and an approval to what was shown) |
| 0157 | form_secret_hard_delete_audit (added: `0157_form_secret_hard_delete_audit.sql`; M18 follow-up F5: audit `cleared` per stored secret on record/form hard deletes, including project/workspace cascades) |
| 0158 | rename_stored_identifiers (added: `0158_rename_stored_identifiers.sql`; Sylvode plugin manifest ids and v3 CHECKs; retire old form protocols and disable/unbind/archive stored plugins for the renamed WASM ABI) |
| 0159 | relation field membership and create receipts (added: `0159_relation_links.sql`) |
| 0160 | form record ownership and unique keys (added: `0160_form_record_owner.sql`) |
| 0161 | commerce B3 counter applications (added: `0161_form_counter_applications.sql`) |
| 0162 | form payment intents and structured address backfill (added: `0162_form_payment_intents.sql`) |
| 0163 | audit_report_generated_by (added: `0163_audit_report_generated_by.sql`; `decision_audit_reports.generated_by` varchar(30) → text so a user UUID fits) |
| 0164 | form_signature_objects (added: `0164_form_signature_objects.sql`; signature ownership, retention and storage cleanup) |
| 0168 | package index refresh claims (added: `0168_package_index_refresh_claims.sql`; per-source fetch lease and completion time) |
| 0166 | personal Watching navigation (`0166_nav_watch_items.sql`) |
| 0167 | relation visitor claims (added: `0167_relation_visitor_claim.sql`; ordered active rows by form, site and visitor) |
| 0169 | sprint items (added: `0169_sprint_items.sql`; sprint membership history and parallel active cycles) |
| 0170 | plugin action receipts (added: `0170_extension_action_receipts.sql`; durable key claims, write-ahead effect journal and replay) |
| 0171 | plugin event subscriptions (added: `0171_plugin_event_rules.sql`; plugin event subscriptions and invalidation) |
| 0172 | console sessions (added: `0172_console_sessions.sql`; per-sign-in console logout and its retention) |
| 0173 | upload slots (added: `0173_upload_slots.sql`; SV-41 single-use project file uploads) |
| 0174 | multipart upload ownership (added: `0174_multipart_uploads.sql`; legacy multipart owners, publication journal and historical backfill) |
| 0175 | collaboration ticket sign-in binding (added: `0175_collab_ticket_console_session.sql`) |
| 0176 | upload objects (added: `0176_upload_objects.sql`; one published owner for multipart and slot uploads) |
| 0177 | per-site visitor accounts and anonymous cart ownership transfer (added: `0177_site_visitor_accounts.sql`) |
| 0178 | server-measured dimensions for published images (added: `0178_upload_image_dimensions.sql`) |
| 0179 | commerce transition keys for plugin events (added: `0179_commerce_event_transitions.sql`) |
| 0180 | bot write approval (added: `0180_bot_write_approval.sql`; per-bot approval requirement, `bot_write` drafts, replay log surface; drops the dead `approval_gate` column) |
| 0181 | tmux CLI alignment for opencode and agy (added: `0181_tmux_cli_opencode_agy.sql`; expands `pbc_cli_check` and `pbc_tmux_cli_check` to `claude`, `codex`, `opencode`, `agy`) |
| 0182 | performance indexes for gallery lookups and worker job polling (added: `0182_perf_indexes.sql`; `upload_objects (workspace_id, project_id, object_key)`, `form_export_jobs`, `form_attachment_package_jobs`) |
| 0183 | oauth_event_outbox retention and workspace cursor indexes (added: `0183_polling_indexes.sql`; `oauth_event_outbox (created_at)` and `(workspace_id, id)`) |
| 0184 | Raise upload size CHECK constraints to 1 GiB (`0184_upload_max_size.sql`; `upload_objects`, `upload_slots`, `pending_multipart_uploads`) |
| 0185 | Extensible CLI catalog check (`0185_cli_catalog_extensible.sql`; replaces fixed 4-CLI CHECK on `project_bot_connections` with `^[a-z0-9]{1,32}$` for all 16 built-in presets and custom CLIs) |
| 0186 | Composable spaces substrate (`0186_composable_spaces.sql`; `projects.is_backing_space`, `sv_spaces`, `sv_mounts`, `sv_links`, entity delete link cleanup triggers, and shadow backfill for existing workspaces/projects) |
| 0187 | Plugin external connectivity and payment gateways (`0187_plugin_external_and_payments.sql`; `installation_settings`, `installation_secrets`, `installation_secret_audit`, `installation_egress_grants`, `plugin_provider_cache`, `plugin_job_runs`, `payment_gateway_configs`, `payment_webhook_receipts`) |
| 0188 | Ramflux v2 interactive action receipts and AI atomic app assembly (`0188_rf_v2_and_app_assembly.sql`; `oauth_action_receipts`, `artefact_drafts` kind `app_assembly` and status `committed`) |
| 0189 | Global enterprise multi-timezone, multi-currency FX snapshots, OIDC/SAML 2.0 SSO, and GDPR export/erasure (`0189_global_enterprise_tz_currency_sso_gdpr.sql`; `users.timezone`, `workspaces.default_timezone`, `workspaces.base_currency`, `workspaces.currency_mode`, `sites.timezone`, `workspace_exchange_rates`, `workspace_sso_providers`, `sso_auth_states`, `sso_identities`, `gdpr_requests`) |
| 0190 | Artefact draft approval events into `oauth_event_outbox` and Stage 3 `ramflux` OAuth scopes (`0190_artefact_drafts_oauth_outbox.sql`; expands `oauth_outbox_source_check`/`oauth_outbox_type_check`, adds `trg_oauth_outbox_draft_insert`/`trg_oauth_outbox_draft_status` for `approval.requested`/`approval.resolved`, and widens `oauth_clients` `ramflux` `allowed_scopes` with `forms:events`, `approvals:read`, `approvals:write`) |
