/**
 * Unit tests for Phase 2A `.svpkg` Plugin Center lifecycle helpers:
 * - `capability-labels.ts` (all 13+ product areas, compositional fallback, zero raw slugs)
 * - `scenario-meta.ts` (slots, friendly titles, scenario badges, site bindings, upgrade detection,
 *   in-use delete guard, upload & publisher key validation)
 * - `market/locale.{en,zh}.json` key parity
 *
 * Run standalone: `node scripts/run-tests.mjs tests/market-lifecycle.test.ts`
 */

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Suite, assert, assertDeepEqual, assertEqual, finish } from './support/harness';
import { describeArea, describeCapability } from '../src/lib/market/capability-labels';
import {
	describeSiteBinding,
	describeSlot,
	detectUpgradeCandidate,
	friendlyPackageTitle,
	liveInstallationsUsingDigest,
	scenarioBadges,
	validatePublisherKeyInput,
	validateUploadFile
} from '../src/lib/market/scenario-meta';
import {
	MAX_PACKAGE_UPLOAD_BYTES,
	type Installation,
	type PackageSummary
} from '../src/lib/market/api';

const suite = new Suite('market-lifecycle');

function makePkg(overrides: Partial<PackageSummary> = {}): PackageSummary {
	return {
		id: 'pkg-1',
		digest: 'sha256:' + 'a'.repeat(64),
		package_key: 'acme/desk',
		version: '1.0.0',
		kind: 'app',
		tier: 'private',
		publisher: { id: 'acme', key_id: 'ed25519:0123456789abcdef0123456789abcdef' },
		custom_code: false,
		summary: { en: 'Desk app', zh: '服务台应用' },
		origin: null,
		...overrides
	};
}

function makeInstallation(overrides: Partial<Installation> = {}): Installation {
	return {
		id: 'inst-1',
		workspace_id: 'ws-1',
		scope: { kind: 'project', project_id: 'proj-1' },
		package_key: 'acme/desk',
		site_id: null,
		status: 'active',
		disabled_reason: null,
		active_generation: 1,
		approver_active: true,
		generations: [
			{
				generation: 1,
				status: 'approved',
				package: { digest: 'sha256:' + 'a'.repeat(64), version: '1.0.0' },
				requested_capabilities: ['forms.records.read'],
				bind_map: {},
				requested_by: { kind: 'user', id: 'u-1' },
				requested_at: '2026-12-04T00:00:00Z',
				reviewed_by: 'u-1',
				reviewed_at: '2026-12-04T00:01:00Z'
			}
		],
		grants: [{ capability: 'forms.records.read', selector: {} }],
		changed_grants: [],
		created_at: '2026-12-04T00:00:00Z',
		...overrides
	};
}

suite.check('translates capabilities across all product areas without leaking raw slugs', () => {
	const samples = [
		'forms.records.read',
		'forms.records.recalculate',
		'work_items.items.create',
		'flow.objects.update/commands',
		'governance.proposals.start_voting',
		'governance.vetoes.escalate',
		'planning.sprints.update',
		'projects.domains.create',
		'layouts.placements.create',
		'nav.project_config.update',
		'sites.pages.create',
		'alerts.issue_alerts.read',
		'tasks.tasks.read',
		'integrations.search.read'
	];

	for (const id of samples) {
		const zh = describeCapability(id, 'zh');
		const en = describeCapability(id, 'en');
		assert(zh.length > 0 && zh !== id && !zh.includes('.'), `zh label for ${id}: ${zh}`);
		assert(en.length > 0 && en !== id && !en.includes('.'), `en label for ${id}: ${en}`);
	}

	assertEqual(
		describeCapability('governance.proposals.start_voting', 'zh'),
		'启动治理提案的正式投票',
		'exact zh governance label'
	);
	assertEqual(
		describeCapability('governance.proposals.start_voting', 'en'),
		'Start voting on a proposal',
		'exact en governance label'
	);
});

suite.check('compositional fallback humanizes unknown capability IDs cleanly', () => {
	const zh = describeCapability('governance.policies.publish', 'zh');
	const en = describeCapability('governance.policies.publish', 'en');
	assert(!zh.includes('.'), `no dots in zh fallback: ${zh}`);
	assert(zh.includes('发布'), `verb translated in zh fallback: ${zh}`);
	assert(!en.includes('.'), `no dots in en fallback: ${en}`);
	assert(en.toLowerCase().includes('publish'), `verb translated in en fallback: ${en}`);

	const areaZh = describeArea('governance', 'zh');
	assertEqual(areaZh.name, '协作治理', 'area zh name');
	const areaEn = describeArea('sites', 'en');
	assertEqual(areaEn.name, 'Sites', 'area en name');
});

suite.check('describes canonical and custom console layout slots in plain language', () => {
	assertEqual(
		describeSlot('form.record.actions', 'zh').label,
		'表单记录操作栏按钮',
		'record actions zh'
	);
	assertEqual(
		describeSlot('form.record.actions', 'en').label,
		'Record action buttons',
		'record actions en'
	);
	assertEqual(
		describeSlot('project.home.widgets', 'zh').label,
		'项目首页看板组件',
		'project home widgets zh'
	);
	assertEqual(describeSlot('page', 'en').label, 'Dedicated console page', 'page slot en');
	const custom = describeSlot('custom.sidebar.panel', 'en');
	assert(custom.label.includes('Custom'), `custom slot humanized: ${custom.label}`);
});

suite.check('derives friendly package titles and scenario badges', () => {
	assertEqual(
		friendlyPackageTitle({ package_key: 'sv/quality-corrective-action' }, 'zh'),
		'质量整改与 CAPA',
		'curated built-in zh title'
	);
	assertEqual(
		friendlyPackageTitle({ package_key: 'sv/commerce' }, 'zh'),
		'电商商城',
		'curated commerce zh title'
	);
	assertEqual(
		friendlyPackageTitle({ package_key: 'sv/code-delivery' }, 'zh'),
		'研发代码交付',
		'curated code-delivery zh title'
	);
	assertEqual(
		friendlyPackageTitle({ package_key: 'sv/service-desk' }, 'zh'),
		'IT 服务台',
		'curated service-desk zh title'
	);
	assertEqual(
		friendlyPackageTitle(
			{ package_key: 'acme/order-alert', summary: { zh: '订单提醒', en: 'Order alerts' } },
			'zh'
		),
		'订单提醒',
		'short zh summary used as crisp title when no explicit title'
	);
	assertEqual(
		friendlyPackageTitle({ package_key: 'acme/order-tracker' }, 'en'),
		'Order Tracker',
		'slug fallback title'
	);
	assertEqual(
		friendlyPackageTitle(
			{ package_key: 'acme/order-tracker', title: { zh: '订单追踪', en: 'Orders' } },
			'zh-CN'
		),
		'订单追踪',
		'explicit localized title wins'
	);

	const badges = scenarioBadges(
		{
			kind: 'app',
			formsCount: 2,
			pagesCount: 3,
			layoutsCount: 1,
			rulesCount: 1,
			actionsCount: 1,
			hasProjectBlock: true,
			custom_code: true
		},
		'zh'
	);
	assertDeepEqual(
		badges.map((b) => b.key),
		['forms', 'site', 'layouts', 'rules', 'actions', 'project', 'wasm'],
		'all scenario badges present'
	);
});

suite.check('summarizes site binding visitor and operator exposures', () => {
	const desc = describeSiteBinding(
		{
			binding_key: 'menu_items',
			bind: 'dish',
			projection: {
				visitor: { read: ['name', 'price'], submit: true },
				operator: { read: ['name', 'price'], update: true }
			}
		},
		'zh'
	);
	assertEqual(desc.hasVisitorAccess, true, 'detects visitor access');
	assert(desc.exposures[0]?.includes('访客'), `visitor exposure summary: ${desc.exposures[0]}`);
	assert(desc.exposures[1]?.includes('操作员'), `operator exposure summary: ${desc.exposures[1]}`);
});

suite.check('detects upgrades from workspace store and public index accurately', () => {
	const v1Digest = 'sha256:' + '1'.repeat(64);
	const v11Digest = 'sha256:' + '2'.repeat(64);
	const v12Digest = 'sha256:' + '3'.repeat(64);

	const pkgV1 = makePkg({ digest: v1Digest, version: '1.0.0' });
	const pkgV11 = makePkg({ digest: v11Digest, version: '1.1.0' });
	const pkgV12 = makePkg({ digest: v12Digest, version: '1.2.0' });
	const inst = makeInstallation({
		generations: [
			{
				generation: 1,
				status: 'approved',
				package: { digest: v1Digest, version: '1.0.0' },
				requested_capabilities: [],
				bind_map: {},
				requested_by: { kind: 'user', id: 'u-1' },
				requested_at: '2026-12-04T00:00:00Z',
				reviewed_by: 'u-1',
				reviewed_at: '2026-12-04T00:01:00Z'
			}
		]
	});

	// Picks highest newer local workspace package (1.2.0 over 1.1.0).
	const localUp = detectUpgradeCandidate(inst, [pkgV1, pkgV11, pkgV12], null);
	assert(localUp !== null && localUp.source === 'workspace', 'workspace upgrade detected');
	assertEqual(localUp.version, '1.2.0', 'highest local version selected');
	assertEqual(localUp.digest, v12Digest, 'matching digest');

	// Detects public index upgrade when origin is present and newer than local.
	const pkgOrigin = makePkg({
		digest: v1Digest,
		version: '1.0.0',
		origin: { source: 'official', plugin_id: 'acme/desk', version: '1.0.0' }
	});
	const publicUp = detectUpgradeCandidate(inst, [pkgOrigin], '2.0.0');
	assert(publicUp !== null && publicUp.source === 'public', 'public upgrade detected');
	assertEqual(publicUp.version, '2.0.0', 'public version selected');

	// Prefers local workspace copy when already imported at same version.
	const pkgV2Local = makePkg({
		digest: v12Digest,
		version: '2.0.0',
		origin: { source: 'official', plugin_id: 'acme/desk', version: '2.0.0' }
	});
	const preferLocal = detectUpgradeCandidate(inst, [pkgOrigin, pkgV2Local], '2.0.0');
	assert(
		preferLocal !== null && preferLocal.source === 'workspace',
		'prefers local copy when available'
	);

	// Never suggests upgrade for revoked installation.
	const revokedInst = makeInstallation({ status: 'revoked' });
	assertEqual(
		detectUpgradeCandidate(revokedInst, [pkgV1, pkgV12], '2.0.0'),
		null,
		'revoked returns null'
	);
});

suite.check('checks live installations using a package digest before deletion', () => {
	const activeDigest = 'sha256:' + 'a'.repeat(64);
	const oldDigest = 'sha256:' + 'b'.repeat(64);
	const activeInst = makeInstallation({
		id: 'inst-active',
		status: 'active',
		active_generation: 2,
		generations: [
			{
				generation: 1,
				status: 'superseded',
				package: { digest: oldDigest, version: '1.0.0' },
				requested_capabilities: [],
				bind_map: {},
				requested_by: { kind: 'user', id: 'u-1' },
				requested_at: '2026-12-01T00:00:00Z',
				reviewed_by: 'u-1',
				reviewed_at: '2026-12-01T00:01:00Z'
			},
			{
				generation: 2,
				status: 'approved',
				package: { digest: activeDigest, version: '1.1.0' },
				requested_capabilities: [],
				bind_map: {},
				requested_by: { kind: 'user', id: 'u-1' },
				requested_at: '2026-12-02T00:00:00Z',
				reviewed_by: 'u-1',
				reviewed_at: '2026-12-02T00:01:00Z'
			}
		]
	});
	const revokedInst = makeInstallation({
		id: 'inst-revoked',
		status: 'revoked',
		active_generation: 1,
		generations: [
			{
				generation: 1,
				status: 'approved',
				package: { digest: oldDigest, version: '1.0.0' },
				requested_capabilities: [],
				bind_map: {},
				requested_by: { kind: 'user', id: 'u-1' },
				requested_at: '2026-12-01T00:00:00Z',
				reviewed_by: 'u-1',
				reviewed_at: '2026-12-01T00:01:00Z'
			}
		]
	});

	assertEqual(
		liveInstallationsUsingDigest(activeDigest, [activeInst, revokedInst]).length,
		1,
		'active digest is in use'
	);
	assertEqual(
		liveInstallationsUsingDigest(oldDigest, [activeInst, revokedInst]).length,
		0,
		'superseded and revoked digests can be deleted'
	);
});

suite.check('validates upload files and publisher key inputs', () => {
	assertEqual(
		validateUploadFile({ name: 'demo.zip', size: 1024 }),
		'invalid_extension',
		'rejects non-svpkg'
	);
	assertEqual(validateUploadFile({ name: 'demo.svpkg', size: 0 }), 'empty_file', 'rejects empty');
	assertEqual(
		validateUploadFile({ name: 'demo.svpkg', size: MAX_PACKAGE_UPLOAD_BYTES + 1 }),
		'too_large',
		'rejects >32 MiB'
	);
	assertEqual(validateUploadFile({ name: 'demo.SVPKG', size: 4096 }), null, 'accepts valid svpkg');

	const validKey = 'A'.repeat(43);
	assertEqual(validatePublisherKeyInput('', validKey), 'publisher_empty', 'empty publisher');
	assertEqual(validatePublisherKeyInput('sv', validKey), 'publisher_reserved', 'reserved sv');
	assertEqual(
		validatePublisherKeyInput('Bad_Name', validKey),
		'publisher_invalid',
		'invalid chars'
	);
	assertEqual(
		validatePublisherKeyInput('acme', 'short'),
		'public_key_invalid',
		'invalid key length'
	);
	assertEqual(validatePublisherKeyInput('acme-corp', validKey), null, 'valid publisher key');
});

suite.check('market locale.en.json and locale.zh.json maintain strict key parity', () => {
	const root = new URL('..', import.meta.url).pathname;
	const en = JSON.parse(readFileSync(join(root, 'src/lib/market/locale.en.json'), 'utf8'));
	const zh = JSON.parse(readFileSync(join(root, 'src/lib/market/locale.zh.json'), 'utf8'));

	function leafKeys(node: unknown, prefix = ''): string[] {
		if (!node || typeof node !== 'object' || Array.isArray(node)) return [prefix];
		return Object.entries(node as Record<string, unknown>).flatMap(([k, v]) =>
			leafKeys(v, prefix ? `${prefix}.${k}` : k)
		);
	}

	assertDeepEqual(leafKeys(en).sort(), leafKeys(zh).sort(), 'en and zh market locale keys match');
});

export const result = suite.result();

if (import.meta.main) finish(result);
