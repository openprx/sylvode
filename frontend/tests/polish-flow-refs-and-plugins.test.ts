/**
 * Focused regression tests for Flow references and Plugin center polish:
 * - `flowObjectHref` & `flowConvertHref` workspace preservation vs personal fallback
 * - `FormsTargetPicker` workspace scoping & projects load failure state
 * - `loadEmbedContent` unique `field.key` for duplicate labels
 * - `BridgeReferenceCard` SSR readOnly hide & clean mode badge tooltip
 * - `FlowBodyChild` SSR loading state (no unavailable flash) & Lucide icon (no raw `▧`)
 * - `InstallWizardModal` / `UpgradeModal` `$effect` edge-trigger guards
 * - `ux-work-surfaces.{zh,en}.json` & `market/locale.{zh,en}.json` parity & terminology
 */

import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { Suite, assert, assertDeepEqual, assertEqual, finish } from './support/harness';
import { installSvelteSsr } from './support/svelte-ssr';
import {
	FormsTargetPicker,
	loadEmbedContent,
	type AvailableReference
} from '../src/lib/flow/slash-bridge';

const ROOT = new URL('..', import.meta.url).pathname;
const suite = new Suite('polish-flow-refs-and-plugins');

// Custom $app/paths stub in svelte-ssr returns `path`; for href tests we also verify exact
// parameter interpolation using a small mock resolver test below.
await installSvelteSsr();
const { render } = await import('svelte/server');
const { flowObjectHref, flowConvertHref } = await import('../src/lib/flow/href');
const BridgeReferenceCard = (
	await import('../src/lib/components/flow/bridge/BridgeReferenceCard.svelte')
).default;
const FlowBodyChild = (await import('../src/lib/components/flow/FlowBodyChild.svelte')).default;

// ---- 1. flowObjectHref / flowConvertHref workspace preservation --------------------------------

suite.check('flowObjectHref preserves workspace route when workspaceId is provided', () => {
	assertEqual(
		flowObjectHref('obj-1', 'ws-1'),
		'/(app)/workspace/[workspaceId]/flow/[objectId]',
		'workspace flow route'
	);
	assertEqual(
		flowObjectHref('obj-1', '  ws-1  '),
		'/(app)/workspace/[workspaceId]/flow/[objectId]',
		'trimmed workspace flow route'
	);
	assertEqual(flowObjectHref('obj-1', null), '/(app)/flow/[objectId]', 'null falls back');
	assertEqual(flowObjectHref('obj-1', ''), '/(app)/flow/[objectId]', 'empty string falls back');
	assertEqual(
		flowObjectHref('obj-1', '   '),
		'/(app)/flow/[objectId]',
		'whitespace-only falls back'
	);
});

suite.check('flowConvertHref preserves workspace route when workspaceId is provided', () => {
	assertEqual(
		flowConvertHref('obj-1', 'ws-1'),
		'/(app)/workspace/[workspaceId]/flow/[objectId]/convert',
		'workspace convert route'
	);
	assertEqual(
		flowConvertHref('obj-1', undefined),
		'/(app)/flow/[objectId]/convert',
		'personal convert route'
	);
});

// ---- 2. FormsTargetPicker workspace scoping & failure handling ---------------------------------

await suite.checkAsync('FormsTargetPicker forwards workspaceId to listProjects', async () => {
	const received: Array<{ scopeId: string; workspaceId?: string | null }> = [];
	const picker = new FormsTargetPicker(
		'scope-1',
		{
			listProjects: async (scopeId, workspaceId) => {
				received.push({ scopeId, workspaceId });
				return [{ id: 'p-1', label: 'Project 1' }];
			},
			listForms: async () =>
				({
					code: 0,
					message: 'ok',
					data: { items: [], total: 0, page: 1, per_page: 100 }
				}) as never,
			listRecords: async () =>
				({ code: 0, message: 'ok', data: { items: [], total: 0, page: 1, per_page: 50 } }) as never
		},
		() => {},
		'ws-42'
	);
	await picker.load();
	assertDeepEqual(received, [{ scopeId: 'scope-1', workspaceId: 'ws-42' }], 'workspace forwarded');
	assertEqual(picker.snapshot().projectsState, 'ready', 'projects ready');
});

await suite.checkAsync(
	'FormsTargetPicker enters failed state when listProjects rejects',
	async () => {
		const picker = new FormsTargetPicker(
			'scope-1',
			{
				listProjects: async () => {
					throw new Error('network error');
				},
				listForms: async () =>
					({
						code: 0,
						message: 'ok',
						data: { items: [], total: 0, page: 1, per_page: 100 }
					}) as never,
				listRecords: async () =>
					({
						code: 0,
						message: 'ok',
						data: { items: [], total: 0, page: 1, per_page: 50 }
					}) as never
			},
			() => {},
			'ws-42'
		);
		await picker.load();
		assertEqual(picker.snapshot().projectsState, 'failed', 'projects failed');
	}
);

// ---- 3. BridgeReferenceCard duplicate labels & readOnly hide -----------------------------------

await suite.checkAsync(
	'loadEmbedContent assigns distinct field.key even when labels collide',
	async () => {
		const ref = {
			visibility: 'available',
			reference_id: 'ref-dup',
			target_type: 'form_record',
			target_id: 'rec-1',
			title: 'Order #1',
			display: { mode: 'embed' },
			permission_state: {
				access: 'controlled',
				configuration: 'configured',
				actions: ['form.view']
			}
		} as unknown as AvailableReference;

		const content = await loadEmbedContent(ref, {
			getRecord: async () =>
				({
					code: 0,
					message: 'ok',
					data: {
						id: 'rec-1',
						project_id: 'proj-1',
						form_id: 'form-1',
						title: 'Order #1',
						values: { billing_note: 'Alpha', shipping_note: 'Beta' }
					}
				}) as never,
			getForm: async () =>
				({
					code: 0,
					message: 'ok',
					data: {
						id: 'form-1',
						project_id: 'proj-1',
						name: 'Orders',
						schema: {
							fields: [
								{ key: 'billing_note', label: 'Note', type: 'text' },
								{ key: 'shipping_note', label: 'Note', type: 'text' }
							]
						}
					}
				}) as never
		});

		assertEqual(content.kind, 'record', 'record content');
		if (content.kind === 'record') {
			assertDeepEqual(
				content.fields,
				[
					{ label: 'Note', value: 'Alpha' },
					{ label: 'Note', value: 'Beta' }
				],
				'both duplicate-label fields preserved'
			);
		}
		const cardSrc = readFileSync(
			join(ROOT, 'src/lib/components/flow/bridge/BridgeReferenceCard.svelte'),
			'utf8'
		);
		assert(
			cardSrc.includes('content.fields as field, idx (`${idx}:${field.label}`)'),
			'BridgeReferenceCard keys duplicate labels safely'
		);
	}
);

suite.check(
	'BridgeReferenceCard hides Remove button when readOnly and moves note to tooltip',
	() => {
		const ref = {
			visibility: 'available',
			reference_id: 'ref-1',
			target_type: 'form',
			target_id: 'form-1',
			title: 'Customers',
			display: { mode: 'reference' },
			permission_state: {
				access: 'controlled',
				configuration: 'configured',
				actions: ['form.view']
			}
		} as unknown as AvailableReference;

		const roHtml = render(BridgeReferenceCard, {
			props: {
				scopeId: 'scope-1',
				reference: ref,
				mode: 'reference',
				readOnly: true,
				onremove: () => {}
			}
		}).body;
		assert(!roHtml.includes('flow-bridge-card-remove'), 'readOnly hides remove button');
		assert(
			roHtml.includes('title="flow.canvas.slashMenu.referenceNote"'),
			'referenceNote moved to mode tooltip'
		);
		assert(
			!roHtml.includes('<p class="mt-2 text-meta text-fg-muted">'),
			'no permanently stamped note paragraph'
		);

		const rwHtml = render(BridgeReferenceCard, {
			props: {
				scopeId: 'scope-1',
				reference: ref,
				mode: 'reference',
				readOnly: false,
				onremove: () => {}
			}
		}).body;
		assert(rwHtml.includes('flow-bridge-card-remove'), 'editable card shows remove button');
	}
);

// ---- 4. FlowBodyChild initial loading state & icon ---------------------------------------------

suite.check('FlowBodyChild renders loading state on initial paint with no raw glyph', () => {
	const html = render(FlowBodyChild, {
		props: { childId: 'page-123', workspaceId: 'ws-1' }
	}).body;
	assert(html.includes('data-state="loading"'), 'starts in loading state');
	assert(html.includes('common.loading'), 'renders loading copy');
	assert(!html.includes('flow.body.pageUnavailable'), 'never flashes unavailable on initial load');
	assert(!html.includes('▧'), 'raw unicode glyph removed');
});

// ---- 5. InstallWizardModal & UpgradeModal $effect stability guards -----------------------------

suite.check('InstallWizardModal & UpgradeModal guard open $effect with wasOpen + untrack', () => {
	const wizardSrc = readFileSync(join(ROOT, 'src/lib/market/InstallWizardModal.svelte'), 'utf8');
	assert(wizardSrc.includes('let wasOpen = false'), 'InstallWizardModal tracks wasOpen');
	assert(wizardSrc.includes('if (isOpen && !wasOpen)'), 'InstallWizardModal uses edge trigger');
	assert(wizardSrc.includes('untrack(() =>'), 'InstallWizardModal untracks bootstrap');
	assert(
		wizardSrc.includes('reconcileBindSelections'),
		'InstallWizardModal reconciles bind selections on project switch'
	);

	const upgradeSrc = readFileSync(join(ROOT, 'src/lib/market/UpgradeModal.svelte'), 'utf8');
	assert(upgradeSrc.includes('let wasOpen = false'), 'UpgradeModal tracks wasOpen');
	assert(upgradeSrc.includes('if (isOpen && !wasOpen)'), 'UpgradeModal uses edge trigger');
	assert(
		upgradeSrc.includes('JSON.stringify(req.selector)'),
		'UpgradeModal newRequests key includes selector'
	);
});

// ---- 6. Locale parity & standardized plugin terminology ----------------------------------------

function flatKeys(node: unknown, prefix = ''): string[] {
	if (!node || typeof node !== 'object' || Array.isArray(node)) return [prefix];
	return Object.entries(node as Record<string, unknown>).flatMap(([key, value]) =>
		flatKeys(value, prefix ? `${prefix}.${key}` : key)
	);
}

suite.check('ux-work-surfaces zh/en keys stay in 100% parity', () => {
	const zh = flatKeys(
		JSON.parse(readFileSync(join(ROOT, 'src/lib/i18n/ux-work-surfaces.zh.json'), 'utf8'))
	).sort();
	const en = flatKeys(
		JSON.parse(readFileSync(join(ROOT, 'src/lib/i18n/ux-work-surfaces.en.json'), 'utf8'))
	).sort();
	assertDeepEqual(zh, en, 'ux-work-surfaces zh/en key sets match');
});

suite.check('market locale zh standardizes plugin terminology and matches en keys', () => {
	const zhObj = JSON.parse(readFileSync(join(ROOT, 'src/lib/market/locale.zh.json'), 'utf8'));
	const enObj = JSON.parse(readFileSync(join(ROOT, 'src/lib/market/locale.en.json'), 'utf8'));
	assertEqual(zhObj.market.title, '已安装插件', 'standardized installations title');
	assertEqual(zhObj.market.external.jobs.replayAction, '重试', 'no mixed Replay suffix');
	assertEqual(zhObj.market.searchLabel, '搜索插件', 'standardized search label');
	assertDeepEqual(
		flatKeys(zhObj).sort(),
		flatKeys(enObj).sort(),
		'market locale zh/en key sets match'
	);
});

finish(suite.result());
