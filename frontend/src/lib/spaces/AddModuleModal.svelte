<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import Check from '@lucide/svelte/icons/check';
	import Link2 from '@lucide/svelte/icons/link-2';
	import Plus from '@lucide/svelte/icons/plus';
	import Dialog from '#lib/ui/dialog/Dialog.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import {
		createMount,
		type ModuleKind,
		type MountResponse,
		type SpaceResponse
	} from '#lib/api/spaces.js';
	import { SUPPORTED_LOCALES } from '#lib/i18n/locales.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import { spacesStore } from './store.svelte.js';
	import { getModuleMeta, moduleCatalog, regionOptions } from './tree.js';
	import { resolveSpaceIcon } from './icons.js';

	interface Props {
		open: boolean;
		workspaceId: string;
		space: SpaceResponse;
		existingMounts: readonly MountResponse[];
		allSpaces: readonly SpaceResponse[];
		allMounts: readonly MountResponse[];
		onclose: () => void;
		onmounted: () => void | Promise<void>;
	}

	let {
		open,
		workspaceId,
		space,
		existingMounts,
		allSpaces,
		allMounts,
		onclose,
		onmounted
	}: Props = $props();

	let activeTab = $state<'quick' | 'link'>('quick');
	let selectedKinds = $state<ModuleKind[]>([]);
	let selectedRegions = $state<string[]>(['global']);
	let selectedLocale = $state('');

	// Tab 2: Link shared module from another space
	let sourceSpaceId = $state('');
	let sourceMountId = $state('');
	let configJson = $state('{}');
	let submitting = $state(false);
	let errorMessage = $state<string | null>(null);

	const quickModules = $derived(moduleCatalog.filter((item) => item.quickToggleable));

	const mountedStandardKinds = $derived(
		new Set(
			existingMounts
				.filter((mount) => mount.target_id === null && mount.mount_mode === 'owned')
				.map((mount) => mount.module_kind)
		)
	);

	const linkableSpaces = $derived(
		allSpaces.filter((candidate) => candidate.id !== space.id && !candidate.is_system_root)
	);

	const sourceMounts = $derived(
		sourceSpaceId ? allMounts.filter((mount) => mount.space_id === sourceSpaceId) : []
	);

	const chosenSourceSpace = $derived(
		linkableSpaces.find((candidate) => candidate.id === sourceSpaceId) ?? null
	);
	const chosenSourceMount = $derived(
		sourceMounts.find((mount) => mount.id === sourceMountId) ?? null
	);

	$effect(() => {
		if (!open) return;
		activeTab = 'quick';
		selectedKinds = [];
		selectedRegions = space.region_code ? [space.region_code] : ['global'];
		selectedLocale = space.default_locale ?? '';
		const firstOther = linkableSpaces[0]?.id ?? '';
		sourceSpaceId = firstOther;
		sourceMountId = allMounts.find((mount) => mount.space_id === firstOther)?.id ?? '';
		configJson = '{}';
		errorMessage = null;
	});

	function toggleKind(kind: ModuleKind) {
		if (mountedStandardKinds.has(kind)) return;
		if (selectedKinds.includes(kind)) {
			selectedKinds = selectedKinds.filter((item) => item !== kind);
		} else {
			selectedKinds = [...selectedKinds, kind];
		}
	}

	function toggleRegion(code: string) {
		if (code === 'global') {
			selectedRegions = ['global'];
			return;
		}
		const withoutGlobal = selectedRegions.filter((item) => item !== 'global');
		if (withoutGlobal.includes(code)) {
			const next = withoutGlobal.filter((item) => item !== code);
			selectedRegions = next.length > 0 ? next : ['global'];
		} else {
			selectedRegions = [...withoutGlobal, code];
		}
	}

	function handleSourceSpaceChange(event: Event & { currentTarget: HTMLSelectElement }) {
		sourceSpaceId = event.currentTarget.value;
		const firstMount = allMounts.find((mount) => mount.space_id === sourceSpaceId);
		sourceMountId = firstMount?.id ?? '';
	}

	function parseConfigObject(raw: string): Record<string, unknown> | null {
		const trimmed = raw.trim();
		if (!trimmed) return {};
		try {
			const parsed: unknown = JSON.parse(trimmed);
			if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) return null;
			return parsed as Record<string, unknown>;
		} catch {
			return null;
		}
	}

	async function handleQuickSubmit() {
		if (submitting || selectedKinds.length === 0) return;
		submitting = true;
		errorMessage = null;

		let created = 0;
		for (let idx = 0; idx < selectedKinds.length; idx++) {
			const kind = selectedKinds[idx];
			const res = await createMount(workspaceId, space.id, {
				module_kind: kind,
				mount_mode: 'owned',
				position: existingMounts.length + idx,
				enabled: true,
				regions: selectedRegions.length > 0 ? selectedRegions : ['global'],
				locales: selectedLocale ? [selectedLocale] : []
			});
			if (res.code !== 0) {
				errorMessage = describeResult(res);
				submitting = false;
				if (created > 0) {
					await spacesStore.refresh(workspaceId);
					await onmounted();
				}
				return;
			}
			created += 1;
		}

		submitting = false;
		toast.success($t('spaces.addModule.addedQuickToast', { values: { count: created } }));
		await spacesStore.refresh(workspaceId);
		await onmounted();
		onclose();
	}

	async function handleLinkSubmit() {
		if (submitting || !chosenSourceSpace || !chosenSourceMount) return;
		const parsedConfig = parseConfigObject(configJson);
		if (!parsedConfig) {
			errorMessage = $t('spaces.addModule.configInvalid');
			return;
		}

		submitting = true;
		errorMessage = null;

		const res = await createMount(workspaceId, space.id, {
			module_kind: chosenSourceMount.module_kind,
			target_id: chosenSourceMount.target_id ?? undefined,
			source_space_id: chosenSourceSpace.id,
			mount_mode: 'linked',
			position: existingMounts.length,
			enabled: true,
			regions: selectedRegions.length > 0 ? selectedRegions : ['global'],
			locales: selectedLocale ? [selectedLocale] : [],
			config: {
				...parsedConfig,
				source_space_id: chosenSourceSpace.id,
				source_space_name: chosenSourceSpace.name
			}
		});

		submitting = false;
		if (res.code !== 0) {
			errorMessage = describeResult(res);
			return;
		}

		toast.success($t('spaces.addModule.addedLinkToast'));
		await spacesStore.refresh(workspaceId);
		await onmounted();
		onclose();
	}
</script>

<Dialog
	{open}
	title={$t('spaces.addModule.title', { values: { space: space.name } })}
	size="wide"
	error={errorMessage}
	testId="add-module-modal"
	{onclose}
>
	<div class="space-y-5">
		<div class="flex items-center gap-1 rounded-control bg-surface p-1" role="tablist">
			<button
				type="button"
				role="tab"
				aria-selected={activeTab === 'quick'}
				onclick={() => {
					activeTab = 'quick';
					errorMessage = null;
				}}
				class="flex-1 rounded-control px-3 py-1.5 text-label font-medium motion-safe:transition-colors {activeTab ===
				'quick'
					? 'bg-raised text-fg'
					: 'text-fg-muted hover:text-fg'}"
			>
				{$t('spaces.addModule.tabQuick')}
			</button>
			<button
				type="button"
				role="tab"
				aria-selected={activeTab === 'link'}
				onclick={() => {
					activeTab = 'link';
					errorMessage = null;
				}}
				class="flex-1 rounded-control px-3 py-1.5 text-label font-medium motion-safe:transition-colors {activeTab ===
				'link'
					? 'bg-raised text-fg'
					: 'text-fg-muted hover:text-fg'}"
			>
				{$t('spaces.addModule.tabLink')}
			</button>
		</div>

		{#if activeTab === 'quick'}
			<p class="text-meta text-fg-muted">{$t('spaces.addModule.quickHint')}</p>

			<div class="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
				{#each quickModules as mod (mod.kind)}
					{@const IconComp = resolveSpaceIcon(mod.icon)}
					{@const already = mountedStandardKinds.has(mod.kind)}
					{@const checked = selectedKinds.includes(mod.kind)}
					<button
						type="button"
						disabled={already}
						aria-pressed={checked}
						data-testid={`module-option-${mod.kind}`}
						onclick={() => toggleKind(mod.kind)}
						class="flex items-start gap-3 rounded-card border p-3 text-left motion-safe:transition-colors {already
							? 'cursor-not-allowed border-line bg-surface text-fg-muted'
							: checked
								? 'border-primary bg-selected text-fg'
								: 'border-line bg-raised text-fg hover:border-line-strong hover:bg-surface'}"
					>
						<span
							class="mt-0.5 flex h-8 w-8 shrink-0 items-center justify-center rounded-control {checked
								? 'bg-primary text-on-primary'
								: 'bg-surface text-fg-muted'}"
						>
							<IconComp size={16} aria-hidden="true" />
						</span>
						<div class="min-w-0 flex-1">
							<div class="flex items-center justify-between gap-2">
								<span class="truncate text-label font-medium text-fg">{$t(mod.titleKey)}</span>
								{#if already}
									<StatusChip tone="neutral">{$t('spaces.addModule.alreadyMounted')}</StatusChip>
								{:else if checked}
									<Check size={15} class="shrink-0 text-primary" aria-hidden="true" />
								{/if}
							</div>
							<p class="mt-0.5 text-caption text-fg-muted">{$t(mod.descriptionKey)}</p>
						</div>
					</button>
				{/each}
			</div>
		{:else}
			<p class="text-meta text-fg-muted">{$t('spaces.addModule.linkHint')}</p>

			{#if linkableSpaces.length === 0}
				<div class="rounded-card border border-line bg-surface p-4 text-support text-fg-muted">
					{$t('spaces.addModule.noOtherSpaces')}
				</div>
			{:else}
				<div class="space-y-4">
					<label class="block space-y-1.5">
						<span class="block text-meta font-medium text-fg">
							{$t('spaces.addModule.sourceSpaceLabel')}
						</span>
						<select
							value={sourceSpaceId}
							onchange={handleSourceSpaceChange}
							data-testid="link-source-space-select"
							class="w-full rounded-control border border-input bg-field px-3 py-2 text-support text-fg"
						>
							<option value="">{$t('spaces.addModule.sourceSpacePlaceholder')}</option>
							{#each linkableSpaces as candidate (candidate.id)}
								<option value={candidate.id}>{candidate.name}</option>
							{/each}
						</select>
					</label>

					<div class="space-y-1.5">
						<span class="block text-meta font-medium text-fg">
							{$t('spaces.addModule.sourceMountLabel')}
						</span>
						{#if sourceMounts.length === 0}
							<p
								class="rounded-control border border-line bg-surface px-3 py-2.5 text-meta text-fg-muted"
							>
								{$t('spaces.addModule.noSourceMounts')}
							</p>
						{:else}
							<div class="grid grid-cols-1 gap-2 sm:grid-cols-2">
								{#each sourceMounts as mount (mount.id)}
									{@const meta = getModuleMeta(mount.module_kind)}
									{@const IconComp = resolveSpaceIcon(meta.icon)}
									{@const picked = sourceMountId === mount.id}
									<button
										type="button"
										aria-pressed={picked}
										onclick={() => (sourceMountId = mount.id)}
										class="flex items-center gap-2.5 rounded-control border px-3 py-2 text-left motion-safe:transition-colors {picked
											? 'border-primary bg-selected text-fg'
											: 'border-line bg-raised text-fg hover:border-line-strong hover:bg-surface'}"
									>
										<IconComp size={15} class="shrink-0 text-fg-muted" aria-hidden="true" />
										<div class="min-w-0 flex-1">
											<div class="truncate text-label font-medium">{$t(meta.titleKey)}</div>
											<div class="text-caption text-fg-muted">
												{$t(`spaces.badges.${mount.mount_mode}`)}
											</div>
										</div>
									</button>
								{/each}
							</div>
						{/if}
					</div>

					<label class="block space-y-1.5">
						<span class="block text-meta font-medium text-fg">
							{$t('spaces.addModule.configLabel')}
						</span>
						<textarea
							bind:value={configJson}
							rows={3}
							placeholder={$t('spaces.addModule.configPlaceholder')}
							class="w-full rounded-control border border-input bg-field px-3 py-2 font-mono text-meta text-fg"
						></textarea>
					</label>
				</div>
			{/if}
		{/if}

		<!-- Shared Region & Locale targeting -->
		<div class="space-y-3 rounded-card border border-line bg-surface p-4">
			<div class="space-y-1.5">
				<span class="block text-meta font-medium text-fg">
					{$t('spaces.addModule.regionsLabel')}
				</span>
				<div class="flex flex-wrap gap-1.5">
					{#each regionOptions as region (region.code)}
						{@const active = selectedRegions.includes(region.code)}
						<button
							type="button"
							aria-pressed={active}
							onclick={() => toggleRegion(region.code)}
							class="rounded-full border px-2.5 py-1 text-caption font-medium motion-safe:transition-colors {active
								? 'border-primary bg-primary text-on-primary'
								: 'border-line bg-raised text-fg-muted hover:border-line-strong hover:text-fg'}"
						>
							{$t(region.labelKey)}
						</button>
					{/each}
				</div>
			</div>

			<label class="block space-y-1.5">
				<span class="block text-meta font-medium text-fg">
					{$t('spaces.addModule.localesLabel')}
				</span>
				<select
					bind:value={selectedLocale}
					class="w-full rounded-control border border-input bg-field px-3 py-2 text-support text-fg"
				>
					<option value="">{$t('spaces.badges.allLocales')}</option>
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
		{#if activeTab === 'quick'}
			<Button
				variant="primary"
				disabled={selectedKinds.length === 0}
				loading={submitting}
				loadingLabel={$t('spaces.addModule.submitting')}
				onclick={handleQuickSubmit}
				data-testid="add-module-quick-submit"
			>
				<Plus size={15} aria-hidden="true" />
				{$t('spaces.addModule.submitQuick', { values: { count: selectedKinds.length } })}
			</Button>
		{:else}
			<Button
				variant="primary"
				disabled={!chosenSourceSpace || !chosenSourceMount}
				loading={submitting}
				loadingLabel={$t('spaces.addModule.submitting')}
				onclick={handleLinkSubmit}
				data-testid="add-module-link-submit"
			>
				<Link2 size={15} aria-hidden="true" />
				{$t('spaces.addModule.submitLink')}
			</Button>
		{/if}
	{/snippet}
</Dialog>
