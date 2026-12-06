<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import Check from '@lucide/svelte/icons/check';
	import Sparkles from '@lucide/svelte/icons/sparkles';
	import Dialog from '#lib/ui/dialog/Dialog.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import { applySpacePreset, type ApplyPresetResponse, type PresetKind } from '#lib/api/spaces.js';
	import { SUPPORTED_LOCALES } from '#lib/i18n/locales.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { toast } from '#lib/stores/toast.js';
	import { spacesStore } from './store.svelte.js';
	import { getModuleMeta, presetCatalog, REGION_OPTION_BY_CODE, regionOptions } from './tree.js';
	import { resolveSpaceIcon } from './icons.js';

	interface Props {
		open: boolean;
		workspaceId: string;
		defaultRegion?: string;
		onclose: () => void;
		onapplied?: (result: ApplyPresetResponse) => void | Promise<void>;
	}

	let { open, workspaceId, defaultRegion = 'global', onclose, onapplied }: Props = $props();

	let selectedPreset = $state<PresetKind>('retail_store');
	let regionCode = $state('global');
	let defaultLocale = $state('');
	let localeTouched = $state(false);
	let submitting = $state(false);
	let errorMessage = $state<string | null>(null);

	$effect(() => {
		if (!open) return;
		selectedPreset = 'retail_store';
		regionCode = REGION_OPTION_BY_CODE.has(defaultRegion) ? defaultRegion : 'global';
		defaultLocale = REGION_OPTION_BY_CODE.get(regionCode)?.defaultLocale ?? '';
		localeTouched = false;
		errorMessage = null;
	});

	function handleRegionChange(event: Event & { currentTarget: HTMLSelectElement }) {
		const next = event.currentTarget.value;
		regionCode = next;
		if (!localeTouched) {
			defaultLocale = REGION_OPTION_BY_CODE.get(next)?.defaultLocale ?? '';
		}
	}

	function handleLocaleChange(event: Event & { currentTarget: HTMLSelectElement }) {
		localeTouched = true;
		defaultLocale = event.currentTarget.value;
	}

	async function handleApply() {
		if (submitting) return;
		submitting = true;
		errorMessage = null;

		try {
			const res = await applySpacePreset(workspaceId, {
				preset: selectedPreset,
				region_code: regionCode || 'global',
				default_locale: defaultLocale || undefined
			});

			if (res.code !== 0 || !res.data) {
				errorMessage = describeResult(res);
				return;
			}

			toast.success(
				$t('spaces.presets.appliedToast', {
					values: {
						spaces: res.data.spaces.length,
						mounts: res.data.mounts.length
					}
				})
			);
			await spacesStore.refresh(workspaceId);
			void projectOptionsStore.ensureWorkspaceLoaded(workspaceId, true);
			await onapplied?.(res.data);
			onclose();
		} finally {
			submitting = false;
		}
	}
</script>

<Dialog
	{open}
	title={$t('spaces.presets.modalTitle')}
	size="wide"
	error={errorMessage}
	testId="space-preset-picker-modal"
	{onclose}
>
	<div class="space-y-5">
		<p class="text-support text-fg-muted">
			{$t('spaces.presets.modalSubtitle')}
		</p>

		<div
			class="grid grid-cols-1 gap-3 sm:grid-cols-2"
			role="radiogroup"
			aria-label={$t('spaces.presets.modalTitle')}
		>
			{#each presetCatalog as preset (preset.kind)}
				{@const Icon = resolveSpaceIcon(preset.icon)}
				{@const active = selectedPreset === preset.kind}
				<button
					type="button"
					role="radio"
					aria-checked={active}
					data-testid={`preset-card-${preset.kind}`}
					onclick={() => (selectedPreset = preset.kind)}
					class="flex flex-col gap-2.5 rounded-card border p-4 text-left motion-safe:transition-colors {active
						? 'border-primary bg-selected'
						: 'border-line bg-raised hover:border-line-strong hover:bg-surface'}"
				>
					<div class="flex items-start justify-between gap-2">
						<div class="flex items-center gap-2.5">
							<span
								class="flex h-9 w-9 shrink-0 items-center justify-center rounded-control {active
									? 'bg-primary text-on-primary'
									: 'bg-surface text-fg'}"
							>
								<Icon size={18} aria-hidden="true" />
							</span>
							<div class="min-w-0">
								<div class="text-label font-semibold text-fg">{$t(preset.titleKey)}</div>
								<div class="text-caption text-fg-muted">{$t(preset.badgeKey)}</div>
							</div>
						</div>
						{#if active}
							<span
								class="flex h-5 w-5 shrink-0 items-center justify-center rounded-full bg-primary text-on-primary"
							>
								<Check size={12} aria-hidden="true" />
							</span>
						{/if}
					</div>

					<p class="text-meta text-fg-muted">{$t(preset.descriptionKey)}</p>

					<div class="mt-auto flex flex-wrap items-center gap-1.5 pt-1">
						<StatusChip tone="neutral">
							{$t('spaces.presets.spacesCount', { values: { count: preset.spacesCount } })}
						</StatusChip>
						{#each preset.modules.slice(0, 4) as modKind (modKind)}
							{@const mod = getModuleMeta(modKind)}
							<span
								class="rounded-control border border-line bg-canvas px-1.5 py-0.5 text-caption text-fg-muted"
							>
								{$t(mod.titleKey)}
							</span>
						{/each}
						{#if preset.modules.length > 4}
							<span class="text-caption text-fg-muted">+{preset.modules.length - 4}</span>
						{/if}
					</div>
				</button>
			{/each}
		</div>

		<div
			class="grid grid-cols-1 gap-3 rounded-card border border-line bg-surface p-4 sm:grid-cols-2"
		>
			<label class="space-y-1.5">
				<span class="block text-meta font-medium text-fg">
					{$t('spaces.presets.regionLabel')}
				</span>
				<select
					value={regionCode}
					onchange={handleRegionChange}
					data-testid="preset-region-select"
					class="w-full rounded-control border border-input bg-field px-3 py-2 text-support text-fg"
				>
					{#each regionOptions as region (region.code)}
						<option value={region.code}>{$t(region.labelKey)}</option>
					{/each}
				</select>
			</label>

			<label class="space-y-1.5">
				<span class="block text-meta font-medium text-fg">
					{$t('spaces.presets.localeLabel')}
				</span>
				<select
					value={defaultLocale}
					onchange={handleLocaleChange}
					data-testid="preset-locale-select"
					class="w-full rounded-control border border-input bg-field px-3 py-2 text-support text-fg"
				>
					<option value="">{$t('spaces.presets.localeAuto')}</option>
					{#each SUPPORTED_LOCALES as loc (loc.code)}
						<option value={loc.code}>{loc.nativeName} ({loc.code})</option>
					{/each}
				</select>
			</label>
		</div>
	</div>

	{#snippet actions()}
		<Button variant="secondary" onclick={onclose} disabled={submitting}>
			{$t('common.cancel')}
		</Button>
		<Button
			variant="primary"
			loading={submitting}
			loadingLabel={$t('spaces.presets.applying')}
			onclick={handleApply}
			data-testid="preset-apply-submit"
		>
			<Sparkles size={15} aria-hidden="true" />
			{$t('spaces.presets.applyAction')}
		</Button>
	{/snippet}
</Dialog>
