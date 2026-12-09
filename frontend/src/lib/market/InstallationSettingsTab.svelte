<svelte:options runes />

<script lang="ts">
	import { untrack } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import { locale, t } from 'svelte-i18n';
	import Plus from '@lucide/svelte/icons/plus';
	import Save from '@lucide/svelte/icons/save';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import {
		getInstallationSettings,
		MAX_SETTINGS_JSON_BYTES,
		putInstallationSettings
	} from '#lib/api/extensions-external.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import IconButton from '#lib/ui/icon-button/IconButton.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Textarea from '#lib/ui/textarea/Textarea.svelte';
	import { shortDate } from './index-logic';
	import {
		isForbiddenSettingsKey,
		kvRowsToObject,
		type SettingsKvRow as KvRow
	} from './settings-kv';

	interface Props {
		workspaceId: string;
		installationId: string;
	}

	let { workspaceId, installationId }: Props = $props();

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let saving = $state(false);
	let updatedAt = $state<string | null>(null);
	let editorMode = $state<'kv' | 'json'>('kv');
	let jsonText = $state('{}');
	let jsonError = $state('');
	let kvRows = $state<KvRow[]>([]);
	let nextRowId = 1;
	let loadToken = 0;

	const lang = $derived($locale ?? 'zh');
	const activeSerialized = $derived(
		editorMode === 'kv' ? JSON.stringify(kvRowsToObject(kvRows), null, 2) : jsonText
	);
	const payloadBytes = $derived(new TextEncoder().encode(activeSerialized).length);
	const overSizeLimit = $derived(payloadBytes > MAX_SETTINGS_JSON_BYTES);

	const kvWarnings = $derived.by(() => {
		if (editorMode !== 'kv') return [] as string[];
		const warnings: string[] = [];
		let hasEmpty = false;
		const seen = new SvelteSet<string>();
		const dupes = new SvelteSet<string>();
		const forbidden = new SvelteSet<string>();
		for (const row of kvRows) {
			const trimmed = row.key.trim();
			if (!trimmed) {
				if (row.value.trim().length > 0) hasEmpty = true;
				continue;
			}
			if (isForbiddenSettingsKey(trimmed)) {
				forbidden.add(trimmed);
				continue;
			}
			if (seen.has(trimmed)) dupes.add(trimmed);
			else seen.add(trimmed);
		}
		if (hasEmpty) warnings.push($t('market.external.settings.warnEmptyKey'));
		for (const key of forbidden) {
			warnings.push($t('market.external.settings.warnForbiddenKey', { values: { key } }));
		}
		for (const key of dupes) {
			warnings.push($t('market.external.settings.warnDuplicateKey', { values: { key } }));
		}
		return warnings;
	});

	function objectToKvRows(obj: Record<string, unknown>): KvRow[] {
		return Object.entries(obj).map(([key, val]) => ({
			id: nextRowId++,
			key,
			value: typeof val === 'string' ? val : JSON.stringify(val)
		}));
	}

	function parseSettingsJson(raw: string): Record<string, unknown> | null {
		try {
			const parsed: unknown = JSON.parse(raw);
			if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
				jsonError = $t('market.external.settings.mustBeObject');
				return null;
			}
			jsonError = '';
			return parsed as Record<string, unknown>;
		} catch {
			jsonError = $t('market.external.settings.invalidJson');
			return null;
		}
	}

	function switchMode(target: 'kv' | 'json') {
		if (target === editorMode) return;
		if (target === 'json') {
			const obj = kvRowsToObject(kvRows);
			jsonText = JSON.stringify(obj, null, 2);
			jsonError = '';
			editorMode = 'json';
			return;
		}
		const parsed = parseSettingsJson(jsonText);
		if (!parsed) return;
		kvRows = objectToKvRows(parsed);
		editorMode = 'kv';
	}

	function addKvRow() {
		kvRows = [...kvRows, { id: nextRowId++, key: '', value: '' }];
	}

	function removeKvRow(id: number) {
		kvRows = kvRows.filter((row) => row.id !== id);
	}

	async function loadSettings(ws: string, instId: string) {
		const token = ++loadToken;
		loading = true;
		loadError = null;
		const res = await getInstallationSettings(ws, instId);
		if (token !== loadToken) return;
		loading = false;
		if (res.code !== 0 || !res.data) {
			loadError = describeResult(res);
			return;
		}
		const obj =
			res.data.settings &&
			typeof res.data.settings === 'object' &&
			!Array.isArray(res.data.settings)
				? res.data.settings
				: {};
		updatedAt = res.data.updated_at;
		jsonText = JSON.stringify(obj, null, 2);
		kvRows = objectToKvRows(obj);
		jsonError = '';
	}

	async function handleSave() {
		if (saving) return;
		const payload = editorMode === 'kv' ? kvRowsToObject(kvRows) : parseSettingsJson(jsonText);
		if (!payload) return;

		const serialized = JSON.stringify(payload, null, 2);
		if (new TextEncoder().encode(serialized).length > MAX_SETTINGS_JSON_BYTES) {
			jsonError = $t('market.external.settings.tooLarge');
			return;
		}

		saving = true;
		const res = await putInstallationSettings(workspaceId, installationId, payload);
		saving = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		updatedAt = res.data.updated_at;
		jsonText = JSON.stringify(res.data.settings ?? {}, null, 2);
		kvRows = objectToKvRows(res.data.settings ?? {});
		jsonError = '';
		toast.success($t('market.external.settings.savedToast'));
	}

	$effect(() => {
		const ws = workspaceId;
		const instId = installationId;
		untrack(() => {
			void loadSettings(ws, instId);
		});
		return () => {
			loadToken += 1;
		};
	});
</script>

<div class="space-y-4 pt-2" data-testid="installation-settings-tab">
	<div class="flex flex-wrap items-center justify-between gap-2">
		<div>
			<h3 class="text-label font-medium text-fg">{$t('market.external.settings.title')}</h3>
			<p class="text-meta text-fg-muted">{$t('market.external.settings.lead')}</p>
		</div>
		<div class="flex items-center gap-1 rounded-control border border-line bg-surface p-0.5">
			<button
				type="button"
				class="rounded-control px-2.5 py-1 text-caption font-medium motion-safe:transition-colors {editorMode ===
				'kv'
					? 'bg-raised text-fg'
					: 'text-fg-muted hover:text-fg'}"
				onclick={() => switchMode('kv')}
			>
				{$t('market.external.settings.modeKv')}
			</button>
			<button
				type="button"
				class="rounded-control px-2.5 py-1 text-caption font-medium motion-safe:transition-colors {editorMode ===
				'json'
					? 'bg-raised text-fg'
					: 'text-fg-muted hover:text-fg'}"
				onclick={() => switchMode('json')}
			>
				{$t('market.external.settings.modeJson')}
			</button>
		</div>
	</div>

	{#if loading}
		<p class="text-support text-fg-muted">{$t('market.loading')}</p>
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			message={loadError}
			action={{ run: () => void loadSettings(workspaceId, installationId) }}
		/>
	{:else}
		{#if editorMode === 'kv'}
			<div class="space-y-3 rounded-card border border-line bg-surface p-4">
				{#if kvRows.length === 0}
					<p class="text-support text-fg-muted">{$t('market.external.settings.emptyKv')}</p>
				{:else}
					<div class="space-y-2.5">
						{#each kvRows as row (row.id)}
							<div class="kv-row">
								<TextField
									label={$t('market.external.settings.keyLabel')}
									placeholder={$t('market.external.settings.keyPlaceholder')}
									bind:value={row.key}
								/>
								<TextField
									label={$t('market.external.settings.valueLabel')}
									placeholder={$t('market.external.settings.valuePlaceholder')}
									bind:value={row.value}
								/>
								<div class="kv-remove">
									<IconButton
										icon={Trash2}
										label={$t('market.external.settings.removeRow')}
										onclick={() => removeKvRow(row.id)}
									/>
								</div>
							</div>
						{/each}
					</div>
				{/if}

				{#if kvWarnings.length > 0}
					<ul
						class="space-y-1 rounded-control border border-warning bg-warning-soft px-3 py-2 text-meta text-fg"
						role="status"
						data-testid="installation-settings-kv-warnings"
					>
						{#each kvWarnings as warning (warning)}
							<li>{warning}</li>
						{/each}
					</ul>
				{/if}

				{#if overSizeLimit}
					<p class="text-meta text-danger" role="alert">
						{$t('market.external.settings.tooLarge')}
					</p>
				{/if}

				<div class="flex flex-wrap items-center justify-between gap-2 pt-1">
					<Button variant="secondary" size="sm" onclick={addKvRow}>
						<Plus size={14} aria-hidden="true" />
						{$t('market.external.settings.addPair')}
					</Button>
					<span class="text-meta text-fg-muted">
						{$t('market.external.settings.kvHint')} · {$t('market.external.settings.jsonHelper', {
							values: { bytes: payloadBytes, max: MAX_SETTINGS_JSON_BYTES }
						})}
					</span>
				</div>
			</div>
		{:else}
			<Textarea
				label={$t('market.external.settings.jsonLabel')}
				helper={$t('market.external.settings.jsonHelper', {
					values: { bytes: payloadBytes, max: MAX_SETTINGS_JSON_BYTES }
				})}
				error={jsonError || (overSizeLimit ? $t('market.external.settings.tooLarge') : undefined)}
				bind:value={jsonText}
				rows={10}
				oninput={() => {
					jsonError = '';
				}}
			/>
		{/if}

		<div class="flex flex-wrap items-center justify-between gap-3">
			<span class="text-meta text-fg-muted">
				{#if updatedAt}
					{$t('market.external.settings.updatedAt', {
						values: { when: shortDate(updatedAt, lang) }
					})}
				{:else}
					{$t('market.external.settings.neverSaved')}
				{/if}
			</span>
			<Button
				variant="primary"
				size="sm"
				loading={saving}
				disabled={overSizeLimit}
				onclick={() => void handleSave()}
				data-testid="installation-settings-save-btn"
			>
				<Save size={14} aria-hidden="true" />
				{$t('market.external.settings.saveAction')}
			</Button>
		</div>
	{/if}
</div>

<style>
	.kv-row {
		display: grid;
		grid-template-columns: minmax(0, 1fr) minmax(0, 1.4fr) auto;
		gap: var(--rf-space-3);
		align-items: end;
	}
	.kv-remove {
		padding-bottom: var(--rf-space-1);
	}
	@media (max-width: 640px) {
		.kv-row {
			grid-template-columns: 1fr;
		}
	}
</style>
