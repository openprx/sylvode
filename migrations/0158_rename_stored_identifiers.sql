-- Freeze plugin manifest identifiers and retire every stored module built for the previous ABI.
-- The runner applies this file and its ledger row in one transaction. Operators must rebuild
-- and reinstall plugins before enabling them again; changing the manifest cannot rename exports.
DO $$
DECLARE
    retired_packages BIGINT;
    retired_library BIGINT;
    retired_bindings BIGINT;
    remaining_bindings BIGINT;
    archived_library BIGINT;
    disabled_plugins BIGINT;
BEGIN
    UPDATE form_plugin_bindings b
       SET package_id = NULL, grants = '{}', generation = generation + 1
      FROM form_plugin_packages p
     WHERE b.package_id = p.id
       AND COALESCE(p.manifest->>'schema_version', '') NOT IN ('openpr.plugin.v3', 'sylvode.plugin.v3');
    GET DIAGNOSTICS retired_bindings = ROW_COUNT;

    -- Invocation and package layout rows cascade; bindings must be cleared before deletion.
    DELETE FROM form_plugin_packages
     WHERE COALESCE(manifest->>'schema_version', '') NOT IN ('openpr.plugin.v3', 'sylvode.plugin.v3');
    GET DIAGNOSTICS retired_packages = ROW_COUNT;

    IF EXISTS (
        SELECT 1 FROM form_plugin_packages p
        JOIN form_plugin_library s ON s.id = p.library_source_id
        WHERE COALESCE(s.manifest->>'schema_version', '') NOT IN ('openpr.plugin.v3', 'sylvode.plugin.v3')
    ) THEN
        RAISE EXCEPTION 'a v3 form plugin package references a retired library entry; refusing identifier migration';
    END IF;

    DELETE FROM form_plugin_library_requests r USING form_plugin_library s
     WHERE r.source_id = s.id
       AND COALESCE(s.manifest->>'schema_version', '') NOT IN ('openpr.plugin.v3', 'sylvode.plugin.v3');
    DELETE FROM form_plugin_library
     WHERE COALESCE(manifest->>'schema_version', '') NOT IN ('openpr.plugin.v3', 'sylvode.plugin.v3');
    GET DIAGNOSTICS retired_library = ROW_COUNT;

    UPDATE form_plugin_packages
       SET manifest = jsonb_set(
           CASE WHEN manifest->'wasm'->>'abi' = 'openpr.plugin.v1'
                THEN jsonb_set(manifest, '{wasm,abi}', '"sylvode.plugin.v1"'::jsonb)
                ELSE manifest END,
           '{schema_version}', '"sylvode.plugin.v3"'::jsonb);

    UPDATE form_plugin_bindings
       SET package_id = NULL, grants = '{}', generation = generation + 1
     WHERE package_id IS NOT NULL;
    GET DIAGNOSTICS remaining_bindings = ROW_COUNT;

    UPDATE form_plugin_library
       SET manifest = jsonb_set(
           CASE WHEN manifest->'wasm'->>'abi' = 'openpr.plugin.v1'
                THEN jsonb_set(manifest, '{wasm,abi}', '"sylvode.plugin.v1"'::jsonb)
                ELSE manifest END,
           '{schema_version}', '"sylvode.plugin.v3"'::jsonb),
           archived_at = COALESCE(archived_at, now());
    GET DIAGNOSTICS archived_library = ROW_COUNT;

    UPDATE plugins
       SET manifest = jsonb_set(manifest, '{schema_version}', '"sylvode.plugin.v1"'::jsonb),
           updated_at = now()
     WHERE manifest->>'schema_version' = 'openpr.plugin.v1';
    UPDATE plugins SET status = 'disabled', updated_at = now() WHERE status = 'active';
    GET DIAGNOSTICS disabled_plugins = ROW_COUNT;

    RAISE NOTICE 'retired % form plugin package(s) and % library entry/entries; unbound % retired and % remaining binding(s); archived % library entry/entries; disabled % system plugin(s)',
        retired_packages, retired_library, retired_bindings, remaining_bindings, archived_library, disabled_plugins;
END $$;

ALTER TABLE form_plugin_packages ADD CONSTRAINT form_plugin_packages_manifest_v3
    CHECK (manifest->>'schema_version' = 'sylvode.plugin.v3');
ALTER TABLE form_plugin_library ADD CONSTRAINT form_plugin_library_manifest_v3
    CHECK (manifest->>'schema_version' = 'sylvode.plugin.v3');
