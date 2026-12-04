<svelte:options runes />

<script lang="ts">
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

	interface Props {
		workspaceId: string;
		installationId: string;
	}

	interface KvRow {
		id: number;
		key: string;
		value: string;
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

	const lang = $derived($locale ?? 'zh');
	const payloadBytes = $derived(new TextEncoder().encode(jsonText).length);
	const overSizeLimit = $derived(payloadBytes > MAX_SETTINGS_JSON_BYTES);

	function objectToKvRows(obj: Record<string, unknown>): KvRow[] {
		return Object.entries(obj).map(([key, val]) => ({
			id: nextRowId++,
			key,
			value: typeof val === 'string' ? val : JSON.stringify(val)
		}));
	}

	function parseScalarOrJson(raw: string): unknown {
		const trimmed = raw.trim();
		if (trimmed === 'true') return true;
		if (trimmed === 'false') return false;
		if (trimmed === 'null') return null;
		if (/^-?\d+(?:\.\d+)?$/.test(trimmed)) {
			const num = Number(trimmed);
			if (Number.isFinite(num)) return num;
		}
		if (
			(trimmed.startsWith('{') && trimmed.endsWith('}')) ||
			(trimmed.startsWith('[') && trimmed.endsWith(']'))
		) {
			try {
				return JSON.parse(trimmed) as unknown;
			} catch {
				return raw;
			}
		}
		return raw;
	}

	function kvRowsToObject(rows: readonly KvRow[]): Record<string, unknown> {
		const out: Record<string, unknown> = {};
		for (const row of rows) {
			const key = row.key.trim();
			if (!key) continue;
			out[key] = parseScalarOrJson(row.value);
		}
		return out;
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

	async function loadSettings() {
		loading = true;
		loadError = null;
		const res = await getInstallationSettings(workspaceId, installationId);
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
		void workspaceId;
		void installationId;
		void loadSettings();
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
		<StateBlock kind="loadFailed" message={loadError} action={{ run: () => void loadSettings() }} />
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

				<div class="flex flex-wrap items-center justify-between gap-2 pt-1">
					<Button variant="secondary" size="sm" onclick={addKvRow}>
						<Plus size={14} aria-hidden="true" />
						{$t('market.external.settings.addPair')}
					</Button>
					<span class="text-meta text-fg-muted">{$t('market.external.settings.kvHint')}</span>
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
