<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import X from '@lucide/svelte/icons/x';
	import Button from '#lib/ui/button/Button.svelte';
	import IconButton from '#lib/ui/icon-button/IconButton.svelte';
	import Switch from '#lib/ui/switch/Switch.svelte';
	import DialogFeedbackBar from '#lib/ui/dialog/DialogFeedbackBar.svelte';
	import { focusTrap } from '#lib/ui/foundations/focus-trap.js';
	import { pushLayer } from '#lib/ui/foundations/layers.js';
	import { portal } from '#lib/ui/foundations/portal.js';
	import { lockScroll } from '#lib/ui/foundations/scroll-lock.js';
	import {
		createSpace,
		updateSpace,
		type ModuleKind,
		type SpaceResponse,
		type UserNodeKind
	} from '#lib/api/spaces.js';
	import { SUPPORTED_LOCALES } from '#lib/i18n/locales.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { toast } from '#lib/stores/toast.js';
	import { spacesStore } from './store.svelte.js';
	import {
		getValidParentCandidates,
		moduleCatalog,
		nodeKindDefaultIcon,
		nodeKindOptions,
		regionOptions
	} from './tree.js';
	import { PICKABLE_SPACE_ICONS, resolveSpaceIcon } from './icons.js';

	interface Props {
		open: boolean;
		mode: 'create' | 'edit';
		workspaceId: string;
		spaces: readonly SpaceResponse[];
		space?: SpaceResponse | null;
		initialParentId?: string | null;
		defaultRegion?: string;
		onclose: () => void;
		onsaved: (savedSpace: SpaceResponse) => void | Promise<void>;
	}

	let {
		open,
		mode,
		workspaceId,
		spaces,
		space = null,
		initialParentId = null,
		defaultRegion = 'global',
		onclose,
		onsaved
	}: Props = $props();

	let name = $state('');
	let icon = $state('folder');
	let iconManuallyPicked = $state(false);
	let nodeKind = $state<UserNodeKind>('space');
	let parentId = $state('');
	let regionCode = $state('global');
	let defaultLocale = $state('');
	let inheritAcl = $state(true);
	let initialModules = $state<ModuleKind[]>(['work_items', 'forms']);
	let submitting = $state(false);
	let errorMessage = $state<string | null>(null);

	const isSystemRoot = $derived(mode === 'edit' && Boolean(space?.is_system_root));
	const parentCandidates = $derived(
		getValidParentCandidates(spaces, mode === 'edit' ? space?.id : null)
	);
	const quickModules = $derived(moduleCatalog.filter((item) => item.quickToggleable));

	$effect(() => {
		if (!open) return;
		errorMessage = null;
		if (mode === 'edit' && space) {
			name = space.name;
			icon = space.icon || 'folder';
			iconManuallyPicked = true;
			nodeKind = space.node_kind === 'workspace_root' ? 'space' : space.node_kind;
			parentId = space.parent_id ?? '';
			regionCode = space.region_code || 'global';
			defaultLocale = space.default_locale ?? '';
			inheritAcl = space.inherit_acl;
			initialModules = [];
		} else {
			name = '';
			icon = 'folder';
			iconManuallyPicked = false;
			nodeKind = 'space';
			const root = spaces.find((s) => s.is_system_root);
			parentId = initialParentId ?? root?.id ?? '';
			regionCode = defaultRegion && defaultRegion !== 'all' ? defaultRegion : 'global';
			defaultLocale = '';
			inheritAcl = true;
			initialModules = ['work_items', 'forms'];
		}
	});

	$effect(() => {
		if (!open) return;
		const stopLayer = pushLayer({ onEscape: () => onclose() });
		const unlock = lockScroll();
		return () => {
			stopLayer();
			unlock();
		};
	});

	function handleNodeKindChange(event: Event & { currentTarget: HTMLSelectElement }) {
		const next = event.currentTarget.value as UserNodeKind;
		nodeKind = next;
		if (!iconManuallyPicked) {
			icon = nodeKindDefaultIcon(next);
		}
	}

	function toggleInitialModule(kind: ModuleKind) {
		if (initialModules.includes(kind)) {
			initialModules = initialModules.filter((item) => item !== kind);
		} else {
			initialModules = [...initialModules, kind];
		}
	}

	function parentOptionLabel(candidate: SpaceResponse): string {
		if (candidate.is_system_root) {
			return $t('spaces.drawer.parentRootOption');
		}
		const indent = candidate.depth > 1 ? `${'— '.repeat(Math.min(candidate.depth - 1, 6))}` : '';
		return `${indent}${candidate.name}`;
	}

	async function handleSubmit(event: SubmitEvent) {
		event.preventDefault();
		if (submitting) return;
		const trimmedName = name.trim();
		if (!trimmedName) {
			errorMessage = $t('spaces.drawer.nameRequired');
			return;
		}

		submitting = true;
		errorMessage = null;

		try {
			if (mode === 'create') {
				const res = await createSpace(workspaceId, {
					name: trimmedName,
					icon,
					node_kind: nodeKind,
					parent_id: parentId || undefined,
					region_code: regionCode || 'global',
					default_locale: defaultLocale || undefined,
					inherit_acl: inheritAcl,
					create_backing_project: true,
					modules: initialModules.length > 0 ? initialModules : undefined
				});
				if (res.code !== 0 || !res.data) {
					errorMessage = describeResult(res);
					return;
				}
				toast.success($t('spaces.drawer.createdToast', { values: { name: res.data.space.name } }));
				await spacesStore.refresh(workspaceId);
				void projectOptionsStore.ensureWorkspaceLoaded(workspaceId, true);
				await onsaved(res.data.space);
				onclose();
				return;
			}

			if (!space) {
				return;
			}

			const res = await updateSpace(workspaceId, space.id, {
				name: trimmedName,
				icon,
				...(isSystemRoot
					? {}
					: {
							node_kind: nodeKind,
							parent_id: parentId && parentId !== space.parent_id ? parentId : undefined
						}),
				region_code: regionCode || 'global',
				default_locale: defaultLocale ? defaultLocale : null,
				inherit_acl: inheritAcl
			});
			if (res.code !== 0 || !res.data) {
				errorMessage = describeResult(res);
				return;
			}
			toast.success($t('spaces.drawer.updatedToast'));
			await spacesStore.refresh(workspaceId);
			void projectOptionsStore.ensureWorkspaceLoaded(workspaceId, true);
			await onsaved(res.data);
			onclose();
		} finally {
			submitting = false;
		}
	}
</script>

{#if open}
	<div class="fixed inset-0 z-50 flex justify-end bg-scrim" use:portal>
		<button
			type="button"
			class="flex-1 cursor-default border-0 bg-transparent"
			aria-label={$t('common.close')}
			onclick={onclose}
		></button>
		<div
			role="dialog"
			aria-modal="true"
			aria-label={mode === 'create'
				? $t('spaces.drawer.createTitle')
				: $t('spaces.drawer.editTitle')}
			data-testid="space-diy-drawer"
			use:focusTrap={{ active: open }}
			class="flex h-full w-full max-w-lg flex-col border-l border-overlay-line bg-overlay text-fg shadow-sheet"
		>
			<header class="flex items-center justify-between gap-3 border-b border-line px-6 py-4">
				<h2 class="text-title font-semibold text-fg">
					{mode === 'create' ? $t('spaces.drawer.createTitle') : $t('spaces.drawer.editTitle')}
				</h2>
				<IconButton icon={X} label={$t('common.close')} onclick={onclose} />
			</header>

			<form class="flex min-h-0 flex-1 flex-col" onsubmit={handleSubmit}>
				<div class="flex-1 space-y-5 overflow-y-auto px-6 py-5">
					<label class="block space-y-1.5">
						<span class="block text-meta font-medium text-fg">
							{$t('spaces.drawer.nameLabel')}
						</span>
						<input
							type="text"
							bind:value={name}
							maxlength={120}
							placeholder={$t('spaces.drawer.namePlaceholder')}
							data-testid="space-drawer-name-input"
							class="w-full rounded-control border border-input bg-field px-3 py-2 text-body text-fg placeholder:text-fg-muted"
						/>
					</label>

					<div class="space-y-2">
						<span class="block text-meta font-medium text-fg">
							{$t('spaces.drawer.iconLabel')}
						</span>
						<div class="grid grid-cols-6 gap-1.5 sm:grid-cols-9">
							{#each PICKABLE_SPACE_ICONS as iconName (iconName)}
								{@const IconComp = resolveSpaceIcon(iconName)}
								{@const selected = icon === iconName}
								<button
									type="button"
									aria-label={iconName}
									aria-pressed={selected}
									onclick={() => {
										icon = iconName;
										iconManuallyPicked = true;
									}}
									class="flex h-9 items-center justify-center rounded-control border motion-safe:transition-colors {selected
										? 'border-primary bg-selected text-primary'
										: 'border-line bg-raised text-fg-muted hover:border-line-strong hover:text-fg'}"
								>
									<IconComp size={16} aria-hidden="true" />
								</button>
							{/each}
						</div>
					</div>

					{#if !isSystemRoot}
						<div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
							<label class="block space-y-1.5">
								<span class="block text-meta font-medium text-fg">
									{$t('spaces.drawer.nodeKindLabel')}
								</span>
								<select
									value={nodeKind}
									onchange={handleNodeKindChange}
									data-testid="space-drawer-kind-select"
									class="w-full rounded-control border border-input bg-field px-3 py-2 text-support text-fg"
								>
									{#each nodeKindOptions as option (option.kind)}
										<option value={option.kind}>{$t(option.labelKey)}</option>
									{/each}
								</select>
							</label>

							<label class="block space-y-1.5">
								<span class="block text-meta font-medium text-fg">
									{$t('spaces.drawer.parentLabel')}
								</span>
								<select
									bind:value={parentId}
									data-testid="space-drawer-parent-select"
									class="w-full rounded-control border border-input bg-field px-3 py-2 text-support text-fg"
								>
									{#each parentCandidates as candidate (candidate.id)}
										<option value={candidate.id}>{parentOptionLabel(candidate)}</option>
									{/each}
								</select>
							</label>
						</div>
					{/if}

					<div class="grid grid-cols-1 gap-4 sm:grid-cols-2">
						<label class="block space-y-1.5">
							<span class="block text-meta font-medium text-fg">
								{$t('spaces.drawer.regionLabel')}
							</span>
							<select
								bind:value={regionCode}
								data-testid="space-drawer-region-select"
								class="w-full rounded-control border border-input bg-field px-3 py-2 text-support text-fg"
							>
								{#each regionOptions as region (region.code)}
									<option value={region.code}>{$t(region.labelKey)}</option>
								{/each}
							</select>
						</label>

						<label class="block space-y-1.5">
							<span class="block text-meta font-medium text-fg">
								{$t('spaces.drawer.localeLabel')}
							</span>
							<select
								bind:value={defaultLocale}
								data-testid="space-drawer-locale-select"
								class="w-full rounded-control border border-input bg-field px-3 py-2 text-support text-fg"
							>
								<option value="">{$t('spaces.drawer.localeInherit')}</option>
								{#each SUPPORTED_LOCALES as loc (loc.code)}
									<option value={loc.code}>{loc.nativeName} ({loc.code})</option>
								{/each}
							</select>
						</label>
					</div>

					<div class="space-y-2 rounded-card border border-line bg-surface p-4">
						<Switch
							bind:checked={inheritAcl}
							label={$t('spaces.drawer.inheritAclLabel')}
							data-testid="space-drawer-acl-switch"
						/>
						<p class="text-meta text-fg-muted">
							{inheritAcl
								? $t('spaces.drawer.inheritAclHintOn')
								: $t('spaces.drawer.inheritAclHintOff')}
						</p>
					</div>

					{#if mode === 'create'}
						<div class="space-y-2">
							<span class="block text-meta font-medium text-fg">
								{$t('spaces.drawer.initialModulesLabel')}
							</span>
							<div class="grid grid-cols-2 gap-2">
								{#each quickModules as mod (mod.kind)}
									{@const IconComp = resolveSpaceIcon(mod.icon)}
									{@const checked = initialModules.includes(mod.kind)}
									<button
										type="button"
										aria-pressed={checked}
										onclick={() => toggleInitialModule(mod.kind)}
										class="flex items-center gap-2 rounded-control border px-3 py-2 text-left text-meta motion-safe:transition-colors {checked
											? 'border-primary bg-selected font-medium text-fg'
											: 'border-line bg-raised text-fg-muted hover:border-line-strong hover:text-fg'}"
									>
										<IconComp size={15} aria-hidden="true" />
										<span class="truncate">{$t(mod.titleKey)}</span>
									</button>
								{/each}
							</div>
						</div>
					{/if}
				</div>

				{#if errorMessage}
					<div class="px-6 pb-3">
						<DialogFeedbackBar
							message={errorMessage}
							tone="danger"
							ondismiss={() => (errorMessage = null)}
						/>
					</div>
				{/if}

				<footer class="flex items-center justify-end gap-2 border-t border-line px-6 py-4">
					<Button variant="secondary" onclick={onclose} disabled={submitting}>
						{$t('common.cancel')}
					</Button>
					<Button
						type="submit"
						variant="primary"
						loading={submitting}
						loadingLabel={$t('spaces.drawer.saving')}
						data-testid="space-drawer-submit"
					>
						{mode === 'create' ? $t('spaces.drawer.createAction') : $t('spaces.drawer.saveAction')}
					</Button>
				</footer>
			</form>
		</div>
	</div>
{/if}
