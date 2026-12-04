<svelte:options runes />

<script lang="ts">
	import { locale, t } from 'svelte-i18n';
	import Clock from '@lucide/svelte/icons/clock';
	import Globe from '@lucide/svelte/icons/globe';
	import Save from '@lucide/svelte/icons/save';
	import { getMyTimezone, updateMyTimezone } from '#lib/api/enterprise.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import {
		ALL_CURATED_TIMEZONES,
		TIMEZONE_GROUPS,
		detectBrowserTimezone,
		formatTimeInTimezone
	} from './global.js';

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let saving = $state(false);
	let timezone = $state('UTC');

	const browserTimezone = detectBrowserTimezone();
	const activeLocale = $derived($locale || 'en-US');
	const hasCustomZone = $derived(Boolean(timezone && !ALL_CURATED_TIMEZONES.includes(timezone)));
	const previewText = $derived(formatTimeInTimezone(timezone, activeLocale));

	async function loadTimezone(): Promise<void> {
		loading = true;
		loadError = null;
		const res = await getMyTimezone();
		loading = false;
		if (res.code !== 0 || !res.data) {
			loadError = describeResult(res);
			return;
		}
		timezone = res.data.timezone || 'UTC';
	}

	async function handleSave(): Promise<void> {
		if (saving) return;
		saving = true;
		const res = await updateMyTimezone(timezone);
		saving = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		timezone = res.data.timezone;
		toast.success($t('enterprise.personalTimezone.saved', { values: { timezone } }));
	}

	function applyBrowserTimezone(): void {
		timezone = browserTimezone;
	}

	$effect(() => {
		void loadTimezone();
	});
</script>

<section class="tz-card" data-testid="personal-timezone-card">
	<header class="card-head">
		<div class="head-row">
			<div class="head-title">
				<Globe size={18} aria-hidden="true" />
				<h2>{$t('enterprise.personalTimezone.title')}</h2>
			</div>
			<StatusChip tone="neutral">{timezone}</StatusChip>
		</div>
		<p class="card-desc">{$t('enterprise.personalTimezone.description')}</p>
	</header>

	{#if loading}
		<StateBlock kind="loading" thing={$t('enterprise.personalTimezone.thing')} />
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			thing={$t('enterprise.personalTimezone.thing')}
			message={loadError}
			action={{ run: () => void loadTimezone() }}
		/>
	{:else}
		<div class="tz-grid">
			<div class="field-block">
				<label class="field-label" for="personal-iana-timezone">
					{$t('enterprise.personalTimezone.label')}
				</label>
				<select
					id="personal-iana-timezone"
					class="select-control"
					bind:value={timezone}
					data-testid="personal-timezone-select"
				>
					{#if hasCustomZone}
						<option value={timezone}>{timezone}</option>
					{/if}
					{#each TIMEZONE_GROUPS as group (group.regionKey)}
						<optgroup label={$t(`enterprise.regions.${group.regionKey}`)}>
							{#each group.zones as zone (zone)}
								<option value={zone}>{zone}</option>
							{/each}
						</optgroup>
					{/each}
				</select>
			</div>

			<div class="preview-box">
				<span class="preview-label">
					<Clock size={14} aria-hidden="true" />
					<span>{$t('enterprise.personalTimezone.previewLabel')}</span>
				</span>
				<span class="preview-value">{previewText}</span>
			</div>
		</div>

		<div class="card-footer">
			<Button variant="secondary" size="sm" onclick={applyBrowserTimezone}>
				{$t('enterprise.personalTimezone.detectButton')} ({browserTimezone})
			</Button>
			<Button
				variant="primary"
				size="sm"
				loading={saving}
				onclick={() => void handleSave()}
				data-testid="personal-timezone-save"
			>
				<Save size={14} aria-hidden="true" />
				{$t('enterprise.personalTimezone.saveButton')}
			</Button>
		</div>
	{/if}
</section>

<style>
	.tz-card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.card-head {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.head-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-3);
	}
	.head-title {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		color: var(--rf-text);
	}
	h2 {
		margin: 0;
		font-size: var(--rf-size-subhead);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.card-desc {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.tz-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(16rem, 1fr));
		gap: var(--rf-space-4);
		align-items: end;
	}
	.field-block {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.field-label {
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.select-control {
		width: 100%;
		height: var(--rf-field-height);
		padding-inline: var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-input-border);
		border-radius: var(--rf-radius-input);
		background: var(--rf-input);
		color: var(--rf-text);
		font: inherit;
		font-size: var(--rf-size-body);
	}
	.select-control:focus-visible {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: -1px;
	}
	.preview-box {
		display: flex;
		flex-direction: column;
		justify-content: center;
		gap: var(--rf-space-1);
		min-height: var(--rf-field-height);
		padding: var(--rf-space-2) var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-input);
		background: var(--rf-bg);
	}
	.preview-label {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-1);
		font-size: var(--rf-size-meta);
		color: var(--rf-secondary);
	}
	.preview-value {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
		font-size: var(--rf-size-secondary);
		color: var(--rf-text);
		font-variant-numeric: tabular-nums;
	}
	.card-footer {
		display: flex;
		flex-wrap: wrap;
		justify-content: flex-end;
		gap: var(--rf-space-3);
	}
</style>
