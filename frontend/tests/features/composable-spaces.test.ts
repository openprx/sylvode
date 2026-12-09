import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
	extractReferencingSpaces,
	type ModuleKind,
	type MountResponse,
	type PresetKind,
	type SpaceResponse
} from '../../src/lib/api/spaces';
import {
	MAX_SPACE_DEPTH,
	buildSpaceTree,
	getSpaceBreadcrumb,
	getValidParentCandidates,
	moduleCatalog,
	presetCatalog,
	regionOptions,
	resolveLinkEndpointHref,
	resolveMountHref
} from '../../src/lib/spaces/tree';

const WS = 'ws-1111';
const ROOT_ID = '00000000-0000-4000-8000-000000000001';
const HQ_ID = '00000000-0000-4000-8000-000000000010';
const CN_ID = '00000000-0000-4000-8000-000000000020';
const EU_ID = '00000000-0000-4000-8000-000000000030';
const SH_STORE_ID = '00000000-0000-4000-8000-000000000021';
const KITCHEN_ID = '00000000-0000-4000-8000-000000000022';

function makeSpace(
	overrides: Partial<SpaceResponse> & Pick<SpaceResponse, 'id' | 'name' | 'slug'>
): SpaceResponse {
	return {
		workspace_id: WS,
		parent_id: ROOT_ID,
		path: [ROOT_ID, overrides.id],
		depth: 1,
		node_kind: 'space',
		icon: 'folder',
		inherit_acl: true,
		is_system_root: false,
		region_code: 'global',
		default_locale: null,
		position: 0,
		properties: {},
		created_at: '2026-12-01T00:00:00Z',
		updated_at: '2026-12-01T00:00:00Z',
		archived_at: null,
		...overrides
	};
}

function makeMount(
	overrides: Partial<MountResponse> & Pick<MountResponse, 'id' | 'space_id' | 'module_kind'>
): MountResponse {
	return {
		workspace_id: WS,
		target_id: null,
		mount_mode: 'owned',
		position: 0,
		enabled: true,
		regions: ['global'],
		locales: [],
		config: {},
		created_at: '2026-12-01T00:00:00Z',
		updated_at: '2026-12-01T00:00:00Z',
		...overrides
	};
}

const sampleSpaces: SpaceResponse[] = [
	makeSpace({
		id: ROOT_ID,
		name: 'Workspace Root',
		slug: '_root',
		parent_id: null,
		path: [ROOT_ID],
		depth: 0,
		node_kind: 'workspace_root',
		is_system_root: true
	}),
	makeSpace({
		id: EU_ID,
		name: 'EU Region',
		slug: 'eu-region',
		node_kind: 'region',
		region_code: 'eu',
		position: 2
	}),
	makeSpace({
		id: HQ_ID,
		name: 'HQ Global',
		slug: 'hq-global',
		node_kind: 'app_space',
		region_code: 'global',
		position: 0
	}),
	makeSpace({
		id: CN_ID,
		name: 'China Ops',
		slug: 'cn-ops',
		node_kind: 'region',
		region_code: 'cn',
		position: 1
	}),
	makeSpace({
		id: SH_STORE_ID,
		name: 'Shanghai Flagship',
		slug: 'sh-flagship',
		parent_id: CN_ID,
		path: [ROOT_ID, CN_ID, SH_STORE_ID],
		depth: 2,
		node_kind: 'store',
		region_code: 'cn',
		position: 0
	}),
	makeSpace({
		id: KITCHEN_ID,
		name: 'Kitchen Asset',
		slug: 'kitchen-asset',
		parent_id: SH_STORE_ID,
		path: [ROOT_ID, CN_ID, SH_STORE_ID, KITCHEN_ID],
		depth: 3,
		node_kind: 'asset',
		region_code: 'cn',
		position: 0
	})
];

const sampleMounts: MountResponse[] = [
	makeMount({ id: 'm-root-1', space_id: ROOT_ID, module_kind: 'site', position: 1 }),
	makeMount({ id: 'm-root-0', space_id: ROOT_ID, module_kind: 'forms', position: 0 }),
	makeMount({ id: 'm-hq-1', space_id: HQ_ID, module_kind: 'forms', regions: ['global'] }),
	makeMount({ id: 'm-sh-cn', space_id: SH_STORE_ID, module_kind: 'site', regions: ['cn'] }),
	makeMount({ id: 'm-sh-eu', space_id: SH_STORE_ID, module_kind: 'alerts', regions: ['eu'] })
];

test('buildSpaceTree builds nested ordered tree and exposes hidden system root mounts separately', () => {
	const tree = buildSpaceTree(sampleSpaces, sampleMounts);

	assert.equal(tree.systemRoot?.id, ROOT_ID);
	assert.deepEqual(
		tree.rootMounts.map((m) => m.id),
		['m-root-0', 'm-root-1']
	);

	// Top-level roots exclude system root and respect position order: HQ (0), CN (1), EU (2)
	assert.deepEqual(
		tree.roots.map((n) => n.space.id),
		[HQ_ID, CN_ID, EU_ID]
	);

	const cnNode = tree.byId.get(CN_ID);
	assert.ok(cnNode);
	assert.deepEqual(
		cnNode.children.map((n) => n.space.id),
		[SH_STORE_ID]
	);

	const shNode = cnNode.children[0];
	assert.deepEqual(
		shNode.children.map((n) => n.space.id),
		[KITCHEN_ID]
	);

	// Breadcrumb skips system root
	assert.deepEqual(
		getSpaceBreadcrumb(KITCHEN_ID, tree.byId).map((s) => s.id),
		[CN_ID, SH_STORE_ID, KITCHEN_ID]
	);
});

test('buildSpaceTree filters spaces and mounts by region while retaining global entries', () => {
	const cnTree = buildSpaceTree(sampleSpaces, sampleMounts, { region: 'cn' });
	assert.deepEqual(
		cnTree.roots.map((n) => n.space.id),
		[HQ_ID, CN_ID]
	);
	assert.equal(cnTree.byId.has(EU_ID), false);
	assert.deepEqual(
		cnTree.byId.get(SH_STORE_ID)?.mounts.map((m) => m.id),
		['m-sh-cn']
	);
	assert.deepEqual(
		cnTree.byId.get(HQ_ID)?.mounts.map((m) => m.id),
		['m-hq-1']
	);
});

test('resolveMountHref resolves all 12 module kinds for standard, root, target, and linked mounts', () => {
	const storeSpace = { id: SH_STORE_ID, is_system_root: false };
	const rootSpace = { id: ROOT_ID, is_system_root: true };
	const targetId = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';

	const expectedProjectRoutes: Record<ModuleKind, string> = {
		work_items: `/workspace/${WS}/projects/${SH_STORE_ID}/issues`,
		board: `/workspace/${WS}/projects/${SH_STORE_ID}/board`,
		sprints: `/workspace/${WS}/projects/${SH_STORE_ID}/cycles`,
		forms: `/workspace/${WS}/projects/${SH_STORE_ID}/forms`,
		form: `/workspace/${WS}/projects/${SH_STORE_ID}/forms?form=${targetId}`,
		flow: `/workspace/${WS}/flow/${targetId}`,
		site: `/workspace/${WS}/projects/${SH_STORE_ID}/sites/${targetId}`,
		installation: `/workspace/${WS}/projects/${SH_STORE_ID}/apps`,
		governance: '/governance',
		layout: `/workspace/${WS}/projects/${SH_STORE_ID}/pages/${targetId}`,
		alerts: `/workspace/${WS}/projects/${SH_STORE_ID}/settings/inbound-sources`,
		ai_runner: `/workspace/${WS}/projects/${SH_STORE_ID}/settings/execution`
	};

	const allKinds = moduleCatalog.map((item) => item.kind);
	assert.equal(allKinds.length, 12);

	for (const kind of allKinds) {
		const needsTarget = ['form', 'flow', 'site', 'layout'].includes(kind);
		const href = resolveMountHref(WS, storeSpace, {
			module_kind: kind,
			target_id: needsTarget ? targetId : null
		});
		assert.equal(href, expectedProjectRoutes[kind], `project href for ${kind}`);
	}

	// Linked mount routes to source_space_id when present
	assert.equal(
		resolveMountHref(WS, storeSpace, {
			module_kind: 'forms',
			target_id: null,
			mount_mode: 'linked',
			config: { source_space_id: HQ_ID }
		}),
		`/workspace/${WS}/projects/${HQ_ID}/forms`
	);

	// System root solo-mode routes
	assert.equal(
		resolveMountHref(WS, rootSpace, { module_kind: 'installation', target_id: null }),
		`/workspace/${WS}/market`
	);
	assert.equal(
		resolveMountHref(WS, rootSpace, { module_kind: 'ai_runner', target_id: null }),
		`/workspace/${WS}/connections`
	);
	assert.equal(
		resolveMountHref(WS, rootSpace, { module_kind: 'flow', target_id: null }),
		`/workspace/${WS}/flow`
	);
});

test('presetCatalog and regionOptions cover every canonical preset and region', () => {
	const expectedPresets: PresetKind[] = [
		'retail_store',
		'solo_shop',
		'factory_ops',
		'software_ai',
		'blank_diy'
	];
	assert.deepEqual(
		presetCatalog.map((item) => item.kind),
		expectedPresets
	);

	const expectedRegions = [
		'global',
		'cn',
		'eu',
		'na',
		'sea',
		'mena',
		'latam',
		'jp',
		'kr',
		'in',
		'anz',
		'uk',
		'af'
	];
	assert.deepEqual(
		regionOptions.map((item) => item.code),
		expectedRegions
	);
});

test('getValidParentCandidates prevents cycles, excludes archived nodes, and enforces max depth', () => {
	const archivedSpace = makeSpace({
		id: '00000000-0000-4000-8000-000000000099',
		name: 'Archived',
		slug: 'archived',
		archived_at: '2026-12-02T00:00:00Z'
	});
	const deepLeaf = makeSpace({
		id: '00000000-0000-4000-8000-000000000088',
		name: 'Deep Node',
		slug: 'deep-node',
		depth: MAX_SPACE_DEPTH - 1
	});

	const spaces = [...sampleSpaces, archivedSpace, deepLeaf];

	// Moving CN_ID (height 2: CN -> SH_STORE -> KITCHEN) cannot move under self, SH_STORE, KITCHEN,
	// archivedSpace, or deepLeaf (depth 15 + 1 + 2 = 18 > 16).
	const candidates = getValidParentCandidates(spaces, CN_ID);
	const candidateIds = candidates.map((s) => s.id);

	assert.ok(candidateIds.includes(ROOT_ID), 'system root stays selectable');
	assert.ok(candidateIds.includes(HQ_ID), 'sibling HQ stays selectable');
	assert.ok(candidateIds.includes(EU_ID), 'sibling EU stays selectable');
	assert.ok(!candidateIds.includes(CN_ID), 'self excluded');
	assert.ok(!candidateIds.includes(SH_STORE_ID), 'direct child excluded');
	assert.ok(!candidateIds.includes(KITCHEN_ID), 'deep descendant excluded');
	assert.ok(!candidateIds.includes(archivedSpace.id), 'archived excluded');
	assert.ok(!candidateIds.includes(deepLeaf.id), 'exceeding max depth excluded');
});

test('extractReferencingSpaces and resolveLinkEndpointHref handle conflicts and internal routes', () => {
	assert.deepEqual(
		extractReferencingSpaces({
			referencing_spaces: [{ id: SH_STORE_ID, name: 'Shanghai Flagship', slug: 'sh-flagship' }]
		}),
		[{ id: SH_STORE_ID, name: 'Shanghai Flagship', slug: 'sh-flagship' }]
	);
	assert.deepEqual(extractReferencingSpaces(null), []);

	assert.equal(
		resolveLinkEndpointHref(WS, 'space', HQ_ID, HQ_ID),
		`/workspace/${WS}/spaces?space=${HQ_ID}`
	);
	assert.equal(
		resolveLinkEndpointHref(WS, 'work_item', 'issue-1', SH_STORE_ID),
		`/workspace/${WS}/projects/${SH_STORE_ID}/issues/issue-1`
	);
	assert.equal(
		resolveLinkEndpointHref(WS, 'form_record', 'rec-1', SH_STORE_ID),
		`/workspace/${WS}/projects/${SH_STORE_ID}/forms/records/rec-1`
	);
	assert.equal(resolveLinkEndpointHref(WS, 'proposal', 'PROP-42', null), '/proposals/PROP-42');
	assert.equal(resolveLinkEndpointHref(WS, 'external', 'https://example.com', null), null);

	// L2: Path traversal and non-UUID linkedSourceId guards
	assert.equal(resolveLinkEndpointHref(WS, 'proposal', '.', null), null);
	assert.equal(resolveLinkEndpointHref(WS, 'proposal', '..', null), null);
	assert.equal(resolveLinkEndpointHref(WS, 'proposal', '../admin', null), null);
	assert.equal(resolveLinkEndpointHref(WS, 'proposal', 'foo/bar', null), null);
	assert.equal(
		resolveMountHref(
			WS,
			{ id: SH_STORE_ID, is_system_root: false },
			{
				module_kind: 'forms',
				target_id: null,
				mount_mode: 'linked',
				config: { source_space_id: '../../settings/members' }
			}
		),
		`/workspace/${WS}/projects/${SH_STORE_ID}/forms`,
		'non-UUID linked source_space_id must be ignored'
	);
});
