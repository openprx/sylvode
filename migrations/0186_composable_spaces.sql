-- Stage 1A: 3-table Composable DIY Substrate (`sv_spaces`, `sv_mounts`, `sv_links`)
-- with zero-breaking shadow compatibility on `projects`.
-- Every statement is safe to run again (idempotent).

-- 1. Shadow compatibility flag on `projects` so space-backed rows can be distinguished
--    from legacy standalone projects during deletion and listing.
ALTER TABLE projects
  ADD COLUMN IF NOT EXISTS is_backing_space BOOLEAN NOT NULL DEFAULT false;

-- 2. Hierarchical composable spaces tree (materialized ancestor UUID path including self).
CREATE TABLE IF NOT EXISTS sv_spaces (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  parent_id UUID NULL REFERENCES sv_spaces(id) ON DELETE CASCADE,
  path UUID[] NOT NULL,
  depth SMALLINT NOT NULL CHECK (depth >= 0 AND depth <= 16),
  node_kind VARCHAR(32) NOT NULL DEFAULT 'space'
    CHECK (node_kind IN ('workspace_root', 'space', 'store', 'region', 'asset', 'app_space')),
  slug VARCHAR(64) NOT NULL,
  name VARCHAR(120) NOT NULL,
  icon VARCHAR(64) NOT NULL DEFAULT 'folder',
  inherit_acl BOOLEAN NOT NULL DEFAULT true,
  is_system_root BOOLEAN NOT NULL DEFAULT false,
  region_code VARCHAR(32) NOT NULL DEFAULT 'global',
  default_locale VARCHAR(16) NULL,
  position INT NOT NULL DEFAULT 0,
  properties JSONB NOT NULL DEFAULT '{}'::jsonb,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  archived_at TIMESTAMPTZ NULL,
  CONSTRAINT sv_spaces_properties_object CHECK (jsonb_typeof(properties) = 'object'),
  CONSTRAINT sv_spaces_path_depth_match CHECK (cardinality(path) = depth + 1)
);

CREATE INDEX IF NOT EXISTS idx_sv_spaces_path_gin
  ON sv_spaces USING GIN (path);

CREATE INDEX IF NOT EXISTS idx_sv_spaces_ws_parent_pos
  ON sv_spaces (workspace_id, parent_id, position);

CREATE UNIQUE INDEX IF NOT EXISTS uq_sv_spaces_ws_system_root
  ON sv_spaces (workspace_id)
  WHERE is_system_root = true;

CREATE UNIQUE INDEX IF NOT EXISTS uq_sv_spaces_ws_slug_active
  ON sv_spaces (workspace_id, slug)
  WHERE archived_at IS NULL;

-- 3. Polymorphic module mounts attached to spaces (detach != destroy).
CREATE TABLE IF NOT EXISTS sv_mounts (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  space_id UUID NOT NULL REFERENCES sv_spaces(id) ON DELETE CASCADE,
  module_kind VARCHAR(32) NOT NULL
    CHECK (module_kind IN (
      'work_items',
      'board',
      'sprints',
      'forms',
      'form',
      'flow',
      'site',
      'installation',
      'governance',
      'layout',
      'alerts',
      'ai_runner'
    )),
  target_id UUID NULL,
  mount_mode VARCHAR(16) NOT NULL DEFAULT 'owned'
    CHECK (mount_mode IN ('owned', 'linked', 'inherited')),
  position INT NOT NULL DEFAULT 0,
  enabled BOOLEAN NOT NULL DEFAULT true,
  regions TEXT[] NOT NULL DEFAULT ARRAY['global']::TEXT[],
  locales TEXT[] NOT NULL DEFAULT ARRAY[]::TEXT[],
  config JSONB NOT NULL DEFAULT '{}'::jsonb,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  updated_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  CONSTRAINT sv_mounts_config_object CHECK (jsonb_typeof(config) = 'object')
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_sv_mounts_space_module_target
  ON sv_mounts (
    space_id,
    module_kind,
    COALESCE(target_id, '00000000-0000-0000-0000-000000000000'::uuid)
  );

CREATE INDEX IF NOT EXISTS idx_sv_mounts_ws_module_target
  ON sv_mounts (workspace_id, module_kind, target_id)
  WHERE target_id IS NOT NULL;

CREATE INDEX IF NOT EXISTS idx_sv_mounts_ws_space_pos
  ON sv_mounts (workspace_id, space_id, position);

-- 4. Universal typed entity links across spaces and modules.
CREATE TABLE IF NOT EXISTS sv_links (
  id UUID PRIMARY KEY DEFAULT gen_random_uuid(),
  workspace_id UUID NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
  source_kind VARCHAR(32) NOT NULL
    CHECK (source_kind IN (
      'space',
      'work_item',
      'form',
      'form_record',
      'flow_page',
      'site',
      'proposal',
      'alert',
      'installation',
      'external'
    )),
  source_id TEXT NOT NULL,
  source_space_id UUID NULL REFERENCES sv_spaces(id) ON DELETE CASCADE,
  target_kind VARCHAR(32) NOT NULL
    CHECK (target_kind IN (
      'space',
      'work_item',
      'form',
      'form_record',
      'flow_page',
      'site',
      'proposal',
      'alert',
      'installation',
      'external'
    )),
  target_id TEXT NOT NULL,
  target_space_id UUID NULL REFERENCES sv_spaces(id) ON DELETE CASCADE,
  relation_type VARCHAR(64) NOT NULL,
  metadata JSONB NOT NULL DEFAULT '{}'::jsonb,
  created_by UUID NULL REFERENCES users(id) ON DELETE SET NULL,
  created_at TIMESTAMPTZ NOT NULL DEFAULT now(),
  CONSTRAINT sv_links_metadata_object CHECK (jsonb_typeof(metadata) = 'object')
);

CREATE UNIQUE INDEX IF NOT EXISTS uq_sv_links_edge
  ON sv_links (workspace_id, source_kind, source_id, target_kind, target_id, relation_type);

CREATE INDEX IF NOT EXISTS idx_sv_links_ws_source
  ON sv_links (workspace_id, source_kind, source_id);

CREATE INDEX IF NOT EXISTS idx_sv_links_ws_target
  ON sv_links (workspace_id, target_kind, target_id);

CREATE INDEX IF NOT EXISTS idx_sv_links_ws_source_space
  ON sv_links (workspace_id, source_space_id);

CREATE INDEX IF NOT EXISTS idx_sv_links_ws_target_space
  ON sv_links (workspace_id, target_space_id);

-- 5. Orphan cleanup triggers on primary entity tables so hard deletes leave no dangling links.
--    Deletes are strictly scoped by `workspace_id` and split into two separate index-backed
--    statements (`idx_sv_links_ws_source` and `idx_sv_links_ws_target`) to prevent cross-tenant
--    side channels and full table scans.
CREATE OR REPLACE FUNCTION sv_cleanup_links_for_deleted_entity()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
  v_kind TEXT := TG_ARGV[0];
  v_id   TEXT := OLD.id::text;
  v_ws   UUID := OLD.workspace_id;
BEGIN
  IF v_ws IS NULL THEN
    RETURN OLD;
  END IF;

  DELETE FROM sv_links
  WHERE workspace_id = v_ws
    AND source_kind = v_kind
    AND source_id = v_id;

  DELETE FROM sv_links
  WHERE workspace_id = v_ws
    AND target_kind = v_kind
    AND target_id = v_id;

  RETURN OLD;
END;
$$;

CREATE OR REPLACE FUNCTION sv_cleanup_links_for_deleted_project_entity()
RETURNS TRIGGER
LANGUAGE plpgsql
AS $$
DECLARE
  v_kind TEXT := TG_ARGV[0];
  v_id   TEXT := OLD.id::text;
  v_ws   UUID;
BEGIN
  SELECT p.workspace_id INTO v_ws
  FROM projects p
  WHERE p.id = OLD.project_id;

  -- Skip cleanly when the parent workspace/project is already being cascade-deleted;
  -- `sv_links.workspace_id` has ON DELETE CASCADE.
  IF v_ws IS NULL THEN
    RETURN OLD;
  END IF;

  DELETE FROM sv_links
  WHERE workspace_id = v_ws
    AND source_kind = v_kind
    AND source_id = v_id;

  DELETE FROM sv_links
  WHERE workspace_id = v_ws
    AND target_kind = v_kind
    AND target_id = v_id;

  RETURN OLD;
END;
$$;

DROP TRIGGER IF EXISTS trg_sv_links_cleanup_sv_spaces ON sv_spaces;
CREATE TRIGGER trg_sv_links_cleanup_sv_spaces
  AFTER DELETE ON sv_spaces
  FOR EACH ROW
  EXECUTE FUNCTION sv_cleanup_links_for_deleted_entity('space');

DROP TRIGGER IF EXISTS trg_sv_links_cleanup_work_items ON work_items;
CREATE TRIGGER trg_sv_links_cleanup_work_items
  AFTER DELETE ON work_items
  FOR EACH ROW
  EXECUTE FUNCTION sv_cleanup_links_for_deleted_project_entity('work_item');

DROP TRIGGER IF EXISTS trg_sv_links_cleanup_project_forms ON project_forms;
CREATE TRIGGER trg_sv_links_cleanup_project_forms
  AFTER DELETE ON project_forms
  FOR EACH ROW
  EXECUTE FUNCTION sv_cleanup_links_for_deleted_entity('form');

DROP TRIGGER IF EXISTS trg_sv_links_cleanup_form_records ON form_records;
CREATE TRIGGER trg_sv_links_cleanup_form_records
  AFTER DELETE ON form_records
  FOR EACH ROW
  EXECUTE FUNCTION sv_cleanup_links_for_deleted_entity('form_record');

DROP TRIGGER IF EXISTS trg_sv_links_cleanup_flow_objects ON flow_objects;
CREATE TRIGGER trg_sv_links_cleanup_flow_objects
  AFTER DELETE ON flow_objects
  FOR EACH ROW
  EXECUTE FUNCTION sv_cleanup_links_for_deleted_entity('flow_page');

DROP TRIGGER IF EXISTS trg_sv_links_cleanup_sites ON sites;
CREATE TRIGGER trg_sv_links_cleanup_sites
  AFTER DELETE ON sites
  FOR EACH ROW
  EXECUTE FUNCTION sv_cleanup_links_for_deleted_entity('site');

DROP TRIGGER IF EXISTS trg_sv_links_cleanup_proposals ON proposals;
CREATE TRIGGER trg_sv_links_cleanup_proposals
  AFTER DELETE ON proposals
  FOR EACH ROW
  EXECUTE FUNCTION sv_cleanup_links_for_deleted_entity('proposal');

DROP TRIGGER IF EXISTS trg_sv_links_cleanup_inbound_alerts ON inbound_alerts;
CREATE TRIGGER trg_sv_links_cleanup_inbound_alerts
  AFTER DELETE ON inbound_alerts
  FOR EACH ROW
  EXECUTE FUNCTION sv_cleanup_links_for_deleted_project_entity('alert');

DROP TRIGGER IF EXISTS trg_sv_links_cleanup_installations ON installations;
CREATE TRIGGER trg_sv_links_cleanup_installations
  AFTER DELETE ON installations
  FOR EACH ROW
  EXECUTE FUNCTION sv_cleanup_links_for_deleted_entity('installation');

-- 6. Shadow backfill for existing workspaces and projects.
WITH new_roots AS (
  SELECT w.id AS workspace_id, gen_random_uuid() AS root_id
  FROM workspaces w
  WHERE NOT EXISTS (
    SELECT 1
    FROM sv_spaces s
    WHERE s.workspace_id = w.id
      AND s.is_system_root = true
  )
)
INSERT INTO sv_spaces (
  id,
  workspace_id,
  parent_id,
  path,
  depth,
  node_kind,
  slug,
  name,
  icon,
  inherit_acl,
  is_system_root,
  region_code,
  default_locale,
  position,
  properties
)
SELECT
  nr.root_id,
  nr.workspace_id,
  NULL,
  ARRAY[nr.root_id]::uuid[],
  0,
  'workspace_root',
  '_root',
  'Workspace Root',
  'workspace',
  true,
  true,
  'global',
  NULL,
  0,
  '{}'::jsonb
FROM new_roots nr
ON CONFLICT DO NOTHING;

WITH project_rows AS (
  SELECT
    p.id,
    p.workspace_id,
    r.id AS root_id,
    COALESCE(
      NULLIF(left(trim(both '-' FROM lower(regexp_replace(p.key, '[^a-zA-Z0-9_-]', '-', 'g'))), 56), ''),
      'space'
    ) || '-' || left(p.id::text, 6) AS slug,
    left(p.name, 120) AS name,
    (ROW_NUMBER() OVER (PARTITION BY p.workspace_id ORDER BY p.created_at, p.id) - 1)::int AS pos,
    p.created_at,
    p.updated_at
  FROM projects p
  JOIN sv_spaces r
    ON r.workspace_id = p.workspace_id
   AND r.is_system_root = true
  WHERE NOT EXISTS (
    SELECT 1 FROM sv_spaces s WHERE s.id = p.id
  )
)
INSERT INTO sv_spaces (
  id,
  workspace_id,
  parent_id,
  path,
  depth,
  node_kind,
  slug,
  name,
  icon,
  inherit_acl,
  is_system_root,
  region_code,
  default_locale,
  position,
  properties,
  created_at,
  updated_at
)
SELECT
  pr.id,
  pr.workspace_id,
  pr.root_id,
  ARRAY[pr.root_id, pr.id]::uuid[],
  1,
  'space',
  pr.slug,
  pr.name,
  'folder',
  true,
  false,
  'global',
  NULL,
  pr.pos,
  '{}'::jsonb,
  pr.created_at,
  pr.updated_at
FROM project_rows pr
ON CONFLICT (id) DO NOTHING;

INSERT INTO sv_mounts (
  workspace_id,
  space_id,
  module_kind,
  target_id,
  mount_mode,
  position,
  enabled,
  regions,
  locales,
  config
)
SELECT
  s.workspace_id,
  s.id,
  m.module_kind,
  NULL::uuid,
  'owned',
  m.pos,
  true,
  ARRAY['global']::TEXT[],
  ARRAY[]::TEXT[],
  '{}'::jsonb
FROM sv_spaces s
JOIN projects p ON p.id = s.id
CROSS JOIN (
  VALUES
    ('work_items', 0),
    ('board', 1),
    ('sprints', 2),
    ('forms', 3),
    ('flow', 4)
) AS m(module_kind, pos)
ON CONFLICT DO NOTHING;
