<svelte:options runes />

<script lang="ts">
	import { untrack } from 'svelte';
	import { t } from 'svelte-i18n';
	import { SvelteSet } from 'svelte/reactivity';
	import { replaceState } from '$app/navigation';
	import { page } from '$app/state';
	import AlertTriangle from '@lucide/svelte/icons/alert-triangle';
	import ArrowRight from '@lucide/svelte/icons/arrow-right';
	import Bot from '@lucide/svelte/icons/bot';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import FolderPlus from '@lucide/svelte/icons/folder-plus';
	import Globe from '@lucide/svelte/icons/globe';
	import Layers from '@lucide/svelte/icons/layers';
	import LayoutTemplate from '@lucide/svelte/icons/layout-template';
	import Lock from '@lucide/svelte/icons/lock';
	import Plus from '@lucide/svelte/icons/plus';
	import ShieldCheck from '@lucide/svelte/icons/shield-check';
	import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
	import Sparkles from '@lucide/svelte/icons/sparkles';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import Unplug from '@lucide/svelte/icons/unplug';
	import Button from '#lib/ui/button/Button.svelte';
	import DestructiveDialog from '#lib/ui/dialog/DestructiveDialog.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import Switch from '#lib/ui/switch/Switch.svelte';
	import {
		deleteMount,
		deleteSpace,
		extractReferencingSpaces,
		updateMount,
		type ApplyPresetResponse,
		type MountResponse,
		type SpaceConflictRef,
		type SpaceResponse
	} from '#lib/api/spaces.js';
	import { getLocaleMeta } from '#lib/i18n/locales.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { toast } from '#lib/stores/toast.js';
	import { spacesStore } from './store.svelte.js';
	import {
		buildSpaceTree,
		getModuleMeta,
		getSpaceBreadcrumb,
		nodeKindDefaultIcon,
		REGION_OPTION_BY_CODE,
		regionOptions,
		resolveMountHref
	} from './tree.js';
	import { resolveSpaceIcon } from './icons.js';
	import AddModuleModal from './AddModuleModal.svelte';
	import AppAssemblyPanel from './AppAssemblyPanel.svelte';
	import PresetPickerModal from './PresetPickerModal.svelte';
	import SpaceDiyDrawer from './SpaceDiyDrawer.svelte';
	import SpaceTreeItem from './SpaceTreeItem.svelte';
	import UniversalLinksPanel from './UniversalLinksPanel.svelte';
	import { listAssemblies, type CommitAssemblyResponse } from '#lib/api/assemblies.js';

	interface Props {
		workspaceId: string;
	}

	let { workspaceId }: Props = $props();

	const storeState = $derived(spacesStore.state(workspaceId));
	const allSpaces = $derived(storeState.spaces);
	const allMounts = $derived(storeState.mounts);
	const loading = $derived(
		(storeState.status === 'idle' || storeState.status === 'loading') && allSpaces.length === 0
	);
	const loadError = $derived(
		(storeState.status === 'error' || storeState.status === 'forbidden') && allSpaces.length === 0
			? (storeState.error ?? $t('common.loadFailed'))
			: null
	);

	let regionFilter = $state<string>('all');
	let selectedSpaceId = $state<string | null>(null);
	const collapsedIds = new SvelteSet<string>();

	// Modals & drawers
	let assemblyModalOpen = $state(false);
	let pendingAssembliesCount = $state(0);
	let presetModalOpen = $state(false);
	let drawerOpen = $state(false);
	let drawerMode = $state<'create' | 'edit'>('create');
	let drawerParentId = $state<string | null>(null);
	let addModuleOpen = $state(false);

	// Safe delete space & detach mount state
	let deleteSpaceOpen = $state(false);
	let deletingSpace = $state(false);
	let spaceConflictRefs = $state<SpaceConflictRef[]>([]);

	let detachCandidate = $state<MountResponse | null>(null);
	let detachingMountId = $state<string | null>(null);
	const detachingMount = $derived(detachingMountId !== null);
	let mountConflictRefs = $state<SpaceConflictRef[]>([]);
	let busyMountId = $state<string | null>(null);

	let lastHandledQuerySpace: string | null = null;

	const tree = $derived(
		buildSpaceTree(allSpaces, allMounts, {
			region: regionFilter === 'all' ? null : regionFilter
		})
	);

	const spaceNameById = $derived(new Map(allSpaces.map((s) => [s.id, s.name])));

	const activeRegions = $derived.by(() => {
		const coreCodes = ['global', 'cn', 'eu', 'na', 'sea', 'mena'];
		const extraCodes = allSpaces
			.filter((space) => !space.is_system_root && Boolean(space.region_code))
			.map((space) => space.region_code);
		return regionOptions.filter(
			(opt) => coreCodes.includes(opt.code) || extraCodes.includes(opt.code)
		);
	});

	const selectedNode = $derived(selectedSpaceId ? (tree.byId.get(selectedSpaceId) ?? null) : null);
	const selectedSpace = $derived(selectedNode?.space ?? null);
	const selectedMounts = $derived(selectedNode?.mounts ?? []);
	const breadcrumb = $derived(selectedSpace ? getSpaceBreadcrumb(selectedSpace.id, tree.byId) : []);
	const SelectedIcon = $derived(
		selectedSpace
			? resolveSpaceIcon(selectedSpace.icon || nodeKindDefaultIcon(selectedSpace.node_kind))
			: Layers
	);

	$effect(() => {
		const ws = workspaceId;
		if (!ws) return;
		let cancelled = false;
		untrack(() => {
			void spacesStore.load(ws);
			void listAssemblies(ws, 'pending').then((res) => {
				if (!cancelled && res.code === 0 && res.data) {
					pendingAssembliesCount = (res.data.assemblies ?? []).length;
				}
			});
		});
		return () => {
			cancelled = true;
		};
	});

	// Keep selection valid whenever tree or URL `?space=` changes (supports deep-linking & sidebar clicks).
	$effect(() => {
		const requested = page.url.searchParams.get('space');
		if (requested && tree.byId.has(requested) && requested !== lastHandledQuerySpace) {
			lastHandledQuerySpace = requested;
			selectedSpaceId = requested;
			spaceConflictRefs = [];
			mountConflictRefs = [];
			const node = tree.byId.get(requested);
			if (node) {
				for (const ancestorId of node.space.path) {
					collapsedIds.delete(ancestorId);
				}
			}
			return;
		}
		if (!requested) {
			lastHandledQuerySpace = null;
		}
		if (selectedSpaceId && tree.byId.has(selectedSpaceId)) {
			return;
		}
		if (tree.roots.length > 0) {
			selectedSpaceId = tree.roots[0].space.id;
		} else if (tree.systemRoot && tree.rootMounts.length > 0) {
			selectedSpaceId = tree.systemRoot.id;
		} else {
			selectedSpaceId = null;
		}
	});

	async function refreshTree(ws = workspaceId, preferredSpaceId?: string | null) {
		await spacesStore.refresh(ws);
		spaceConflictRefs = [];
		mountConflictRefs = [];
		if (preferredSpaceId !== undefined) {
			selectedSpaceId = preferredSpaceId;
		}
	}

	function toggleCollapsed(spaceId: string) {
		if (collapsedIds.has(spaceId)) collapsedIds.delete(spaceId);
		else collapsedIds.add(spaceId);
	}

	function openCreateSpace(parentId: string | null = null) {
		drawerMode = 'create';
		drawerParentId = parentId;
		drawerOpen = true;
	}

	function openEditSpace() {
		if (!selectedSpace) return;
		drawerMode = 'edit';
		drawerParentId = selectedSpace.parent_id;
		drawerOpen = true;
	}

	function selectSpace(spaceId: string) {
		selectedSpaceId = spaceId;
		lastHandledQuerySpace = spaceId;
		spaceConflictRefs = [];
		mountConflictRefs = [];
		if (typeof window !== 'undefined') {
			const nextUrl = new URL(page.url.href);
			if (nextUrl.searchParams.get('space') !== spaceId) {
				nextUrl.searchParams.set('space', spaceId);
				// eslint-disable-next-line svelte/no-navigation-without-resolve -- preserving current route path with updated query param
				replaceState(nextUrl, page.state);
			}
		}
	}

	function regionLabelOf(code: string): string {
		const opt = REGION_OPTION_BY_CODE.get(code);
		return opt ? $t(opt.labelKey) : code.toUpperCase();
	}

	function localeLabelOf(code: string | null): string {
		if (!code) return $t('spaces.badges.allLocales');
		const meta = getLocaleMeta(code);
		return meta ? meta.nativeName : code;
	}

	function mountSourceSpaceName(mount: MountResponse): string | null {
		if (mount.mount_mode !== 'linked') return null;
		const cfg = mount.config ?? {};
		if (typeof cfg.source_space_name === 'string' && cfg.source_space_name.trim()) {
			return cfg.source_space_name.trim();
		}
		if (typeof cfg.source_space_id === 'string') {
			return spaceNameById.get(cfg.source_space_id) ?? null;
		}
		return null;
	}

	function handlePresetApplied(result: ApplyPresetResponse) {
		const firstCreatedId = result.spaces[0]?.id ?? null;
		spaceConflictRefs = [];
		mountConflictRefs = [];
		if (firstCreatedId) selectedSpaceId = firstCreatedId;
	}

	function handleAssemblyCommitted(result: CommitAssemblyResponse) {
		const firstCreatedId = result.spaces[0]?.id ?? null;
		spaceConflictRefs = [];
		mountConflictRefs = [];
		if (firstCreatedId) selectedSpaceId = firstCreatedId;
	}

	function handleSpaceSaved(saved: SpaceResponse) {
		spaceConflictRefs = [];
		mountConflictRefs = [];
		selectedSpaceId = saved.id;
	}

	async function handleToggleMount(mount: MountResponse, nextEnabled: boolean) {
		if (!selectedSpace || busyMountId) return;
		busyMountId = mount.id;
		const res = await updateMount(workspaceId, selectedSpace.id, mount.id, {
			enabled: nextEnabled
		});
		busyMountId = null;

		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}

		spacesStore.upsertMount(workspaceId, res.data);
		toast.success(nextEnabled ? $t('spaces.mounts.toggledOn') : $t('spaces.mounts.toggledOff'));
	}

	async function performDetachMount(mount: MountResponse) {
		if (!selectedSpace || detachingMountId !== null) return;
		detachingMountId = mount.id;
		mountConflictRefs = [];

		const res = await deleteMount(workspaceId, selectedSpace.id, mount.id);
		detachingMountId = null;

		if (res.code !== 0) {
			const refs = extractReferencingSpaces(res.details);
			if (refs.length > 0) {
				mountConflictRefs = refs;
			}
			toast.error(describeResult(res));
			detachCandidate = null;
			return;
		}

		spacesStore.removeMount(workspaceId, mount.id);
		detachCandidate = null;
		toast.success($t('spaces.mounts.detached'));
	}

	function requestDetachMount(mount: MountResponse) {
		mountConflictRefs = [];
		if (mount.mount_mode === 'linked') {
			void performDetachMount(mount);
			return;
		}
		detachCandidate = mount;
	}

	async function handleConfirmDeleteSpace() {
		if (!selectedSpace || deletingSpace) return;
		deletingSpace = true;
		spaceConflictRefs = [];

		const targetId = selectedSpace.id;
		const res = await deleteSpace(workspaceId, targetId);
		deletingSpace = false;

		if (res.code !== 0) {
			const refs = extractReferencingSpaces(res.details);
			if (refs.length > 0) {
				spaceConflictRefs = refs;
			}
			toast.error(describeResult(res));
			deleteSpaceOpen = false;
			return;
		}

		deleteSpaceOpen = false;
		toast.success($t('spaces.deleteDialog.deleted'));
		void projectOptionsStore.ensureWorkspaceLoaded(workspaceId, true);
		await refreshTree(workspaceId, null);
	}
</script>

<div class="mx-auto max-w-7xl space-y-5" data-testid="composable-spaces-page">
	<!-- Top Page Header -->
	<header
		class="flex flex-col gap-4 border-b border-line pb-5 lg:flex-row lg:items-center lg:justify-between"
	>
		<div class="min-w-0 space-y-1">
			<div class="flex items-center gap-2.5">
				<span class="flex h-9 w-9 items-center justify-center rounded-card bg-surface text-fg">
					<Layers size={18} aria-hidden="true" />
				</span>
				<h1 class="truncate text-page font-semibold text-fg">{$t('spaces.title')}</h1>
			</div>
			<p class="text-support text-fg-muted">{$t('spaces.subtitle')}</p>
		</div>

		<div class="flex flex-wrap items-center gap-2">
			<Button
				variant="secondary"
				onclick={() => (assemblyModalOpen = true)}
				data-testid="spaces-open-assembly-btn"
			>
				<Bot size={15} aria-hidden="true" />
				{$t('spaces.assembly.openButton')}
				{#if pendingAssembliesCount > 0}
					<StatusChip tone="warning">{pendingAssembliesCount}</StatusChip>
				{/if}
			</Button>
			<Button
				variant="secondary"
				onclick={() => (presetModalOpen = true)}
				data-testid="spaces-open-preset-btn"
			>
				<LayoutTemplate size={15} aria-hidden="true" />
				{$t('spaces.applyPreset')}
			</Button>
			<Button
				variant="primary"
				onclick={() => openCreateSpace(null)}
				data-testid="spaces-create-btn"
			>
				<Plus size={15} aria-hidden="true" />
				{$t('spaces.newSpace')}
			</Button>
		</div>
	</header>

	<!-- Region Filter Pill Bar -->
	<div
		class="flex flex-wrap items-center gap-1.5"
		role="group"
		aria-label={$t('spaces.drawer.regionLabel')}
	>
		<button
			type="button"
			aria-pressed={regionFilter === 'all'}
			onclick={() => (regionFilter = 'all')}
			class="rounded-full border px-3 py-1 text-caption font-medium motion-safe:transition-colors {regionFilter ===
			'all'
				? 'border-primary bg-primary text-on-primary'
				: 'border-line bg-raised text-fg-muted hover:border-line-strong hover:text-fg'}"
		>
			{$t('spaces.allRegions')}
		</button>
		{#each activeRegions as region (region.code)}
			<button
				type="button"
				aria-pressed={regionFilter === region.code}
				onclick={() => (regionFilter = region.code)}
				class="rounded-full border px-3 py-1 text-caption font-medium motion-safe:transition-colors {regionFilter ===
				region.code
					? 'border-primary bg-primary text-on-primary'
					: 'border-line bg-raised text-fg-muted hover:border-line-strong hover:text-fg'}"
			>
				{$t(region.labelKey)}
			</button>
		{/each}
	</div>

	{#if loading}
		<div
			class="grid grid-cols-1 gap-5 lg:grid-cols-[290px_minmax(0,1fr)]"
			role="status"
			aria-live="polite"
		>
			<div class="h-80 animate-pulse rounded-card border border-line bg-raised"></div>
			<div class="h-96 animate-pulse rounded-card border border-line bg-raised"></div>
		</div>
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			message={loadError}
			action={{ run: () => void refreshTree(workspaceId) }}
		/>
	{:else}
		<div class="grid grid-cols-1 gap-5 lg:grid-cols-[290px_minmax(0,1fr)]">
			<!-- Left Tree Pane -->
			<aside
				class="flex flex-col rounded-card border border-line bg-raised p-3"
				aria-label={$t('spaces.treeTitle')}
				data-testid="spaces-tree-pane"
			>
				<div class="mb-2 flex items-center justify-between px-2 py-1">
					<span class="text-meta font-semibold text-fg-muted">{$t('spaces.treeTitle')}</span>
					<button
						type="button"
						onclick={() => openCreateSpace(null)}
						aria-label={$t('spaces.newSpace')}
						title={$t('spaces.newSpace')}
						class="rounded-control p-1 text-fg-muted hover:bg-surface hover:text-fg"
					>
						<FolderPlus size={15} aria-hidden="true" />
					</button>
				</div>

				{#if tree.systemRoot && tree.rootMounts.length > 0}
					{@const rootSelected = selectedSpaceId === tree.systemRoot.id}
					<button
						type="button"
						onclick={() => selectSpace(tree.systemRoot!.id)}
						data-testid="space-tree-direct-workbench"
						class="mb-2 flex w-full items-center justify-between gap-2 rounded-row border px-2.5 py-2 text-left motion-safe:transition-colors {rootSelected
							? 'border-primary bg-selected text-fg'
							: 'border-line bg-surface text-fg hover:border-line-strong'}"
					>
						<span class="flex min-w-0 items-center gap-2">
							<Sparkles size={15} class="shrink-0 text-primary" aria-hidden="true" />
							<span class="truncate text-label font-semibold">
								{$t('spaces.directWorkbench')}
							</span>
						</span>
						<span
							class="rounded-full bg-raised px-1.5 py-0.5 text-caption font-medium text-fg-muted"
						>
							{tree.rootMounts.length}
						</span>
					</button>
				{/if}

				{#if tree.roots.length === 0 && tree.rootMounts.length === 0}
					<div class="flex flex-col items-center gap-3 px-3 py-8 text-center">
						<Layers size={24} class="text-fg-muted" aria-hidden="true" />
						<div class="space-y-1">
							<p class="text-label font-medium text-fg">{$t('spaces.treeEmptyTitle')}</p>
							<p class="text-caption text-fg-muted">{$t('spaces.treeEmptyBody')}</p>
						</div>
						<Button size="sm" variant="secondary" onclick={() => (presetModalOpen = true)}>
							<LayoutTemplate size={14} aria-hidden="true" />
							{$t('spaces.applyPreset')}
						</Button>
					</div>
				{:else}
					<ul class="space-y-0.5">
						{#each tree.roots as rootNode (rootNode.space.id)}
							<SpaceTreeItem
								node={rootNode}
								{selectedSpaceId}
								{collapsedIds}
								onselect={selectSpace}
								ontoggle={toggleCollapsed}
								onaddchild={(pid) => openCreateSpace(pid)}
							/>
						{/each}
					</ul>
				{/if}
			</aside>

			<!-- Right Detail Pane -->
			<div class="min-w-0 space-y-5" data-testid="spaces-detail-pane">
				{#if !selectedSpace}
					<div
						class="flex flex-col items-center justify-center gap-4 rounded-card border border-line bg-raised p-10 text-center"
					>
						<Layers size={28} class="text-fg-muted" aria-hidden="true" />
						<p class="max-w-md text-support text-fg-muted">{$t('spaces.selectSpaceHint')}</p>
						<div class="flex flex-wrap items-center justify-center gap-2">
							<Button variant="secondary" onclick={() => (presetModalOpen = true)}>
								<LayoutTemplate size={15} aria-hidden="true" />
								{$t('spaces.applyPreset')}
							</Button>
							<Button variant="secondary" onclick={() => openCreateSpace(null)}>
								<Plus size={15} aria-hidden="true" />
								{$t('spaces.newSpace')}
							</Button>
						</div>
					</div>
				{:else}
					<!-- Selected Space Header Card -->
					<section class="rounded-card border border-line bg-raised p-5">
						{#if breadcrumb.length > 1}
							<nav
								aria-label={$t('overview.breadcrumbLabel')}
								class="mb-2 flex flex-wrap items-center gap-1 text-caption text-fg-muted"
							>
								{#each breadcrumb as crumb, idx (crumb.id)}
									{#if idx > 0}
										<ChevronRight size={12} aria-hidden="true" />
									{/if}
									{#if crumb.id === selectedSpace.id}
										<span class="font-medium text-fg">{crumb.name}</span>
									{:else}
										<button
											type="button"
											onclick={() => selectSpace(crumb.id)}
											class="hover:text-fg hover:underline"
										>
											{crumb.name}
										</button>
									{/if}
								{/each}
							</nav>
						{/if}

						<div class="flex flex-col gap-4 sm:flex-row sm:items-start sm:justify-between">
							<div class="flex min-w-0 items-start gap-3">
								<span
									class="flex h-11 w-11 shrink-0 items-center justify-center rounded-card bg-surface text-fg"
								>
									<SelectedIcon size={20} aria-hidden="true" />
								</span>
								<div class="min-w-0 space-y-1.5">
									<h2
										class="truncate text-title font-semibold text-fg"
										data-testid="selected-space-name"
									>
										{selectedSpace.is_system_root
											? $t('spaces.directWorkbench')
											: selectedSpace.name}
									</h2>
									{#if selectedSpace.is_system_root}
										<p class="text-meta text-fg-muted">{$t('spaces.directWorkbenchHint')}</p>
									{/if}
									<div class="flex flex-wrap items-center gap-1.5">
										<StatusChip tone="neutral">
											{$t(`spaces.nodeKinds.${selectedSpace.node_kind}`)}
										</StatusChip>
										<StatusChip tone="neutral">
											<Globe size={12} class="mr-1 inline" aria-hidden="true" />
											{regionLabelOf(selectedSpace.region_code)}
										</StatusChip>
										{#if selectedSpace.default_locale}
											<StatusChip tone="neutral">
												{localeLabelOf(selectedSpace.default_locale)}
											</StatusChip>
										{/if}
										<StatusChip tone={selectedSpace.inherit_acl ? 'success' : 'warning'}>
											{#if selectedSpace.inherit_acl}
												<ShieldCheck size={12} class="mr-1 inline" aria-hidden="true" />
												{$t('spaces.badges.aclInherited')}
											{:else}
												<Lock size={12} class="mr-1 inline" aria-hidden="true" />
												{$t('spaces.badges.aclIsolated')}
											{/if}
										</StatusChip>
									</div>
								</div>
							</div>

							<div class="flex flex-wrap items-center gap-2">
								{#if !selectedSpace.is_system_root}
									<Button
										size="sm"
										variant="secondary"
										onclick={() => openCreateSpace(selectedSpace.id)}
									>
										<Plus size={14} aria-hidden="true" />
										{$t('spaces.newChildSpace')}
									</Button>
								{/if}
								<Button
									size="sm"
									variant="secondary"
									onclick={openEditSpace}
									data-testid="space-edit-diy-btn"
								>
									<SlidersHorizontal size={14} aria-hidden="true" />
									{$t('spaces.actions.editDiy')}
								</Button>
								{#if !selectedSpace.is_system_root}
									<Button
										size="sm"
										variant="danger-quiet"
										onclick={() => {
											spaceConflictRefs = [];
											deleteSpaceOpen = true;
										}}
										data-testid="space-delete-btn"
									>
										<Trash2 size={14} aria-hidden="true" />
										{$t('spaces.actions.deleteSpace')}
									</Button>
								{/if}
							</div>
						</div>

						{#if spaceConflictRefs.length > 0}
							<div
								role="alert"
								class="mt-4 space-y-2 rounded-card border border-line bg-danger-soft p-3.5 text-meta text-danger"
								data-testid="space-delete-conflict-banner"
							>
								<div class="flex items-center gap-2 font-semibold">
									<AlertTriangle size={15} aria-hidden="true" />
									<span>{$t('spaces.deleteDialog.conflictTitle')}</span>
								</div>
								<p class="text-fg">{$t('spaces.deleteDialog.conflictBody')}</p>
								<div class="flex flex-wrap gap-1.5">
									{#each spaceConflictRefs as ref (ref.id)}
										<button
											type="button"
											onclick={() => selectSpace(ref.id)}
											class="rounded-control border border-line bg-raised px-2.5 py-1 text-caption font-medium text-fg hover:border-line-strong"
										>
											{ref.name}
										</button>
									{/each}
								</div>
							</div>
						{/if}
					</section>

					<!-- Mounted Building Blocks Grid -->
					<section class="space-y-4 rounded-card border border-line bg-raised p-5">
						<div class="flex flex-wrap items-start justify-between gap-3">
							<div>
								<h3 class="text-subhead font-semibold text-fg">
									{$t('spaces.mounts.title')}
									<span class="ml-1 text-support font-normal text-fg-muted">
										({selectedMounts.length})
									</span>
								</h3>
								<p class="mt-0.5 text-meta text-fg-muted">{$t('spaces.mounts.subtitle')}</p>
							</div>
							<Button
								size="sm"
								variant="primary"
								onclick={() => (addModuleOpen = true)}
								data-testid="space-add-module-btn"
							>
								<Plus size={14} aria-hidden="true" />
								{$t('spaces.actions.addModule')}
							</Button>
						</div>

						{#if mountConflictRefs.length > 0}
							<div
								role="alert"
								class="space-y-2 rounded-card border border-line bg-danger-soft p-3.5 text-meta text-danger"
								data-testid="mount-detach-conflict-banner"
							>
								<div class="flex items-center gap-2 font-semibold">
									<AlertTriangle size={15} aria-hidden="true" />
									<span>{$t('spaces.mounts.conflictTitle')}</span>
								</div>
								<p class="text-fg">{$t('spaces.mounts.conflictBody')}</p>
								<div class="flex flex-wrap gap-1.5">
									{#each mountConflictRefs as ref (ref.id)}
										<button
											type="button"
											onclick={() => selectSpace(ref.id)}
											class="rounded-control border border-line bg-raised px-2.5 py-1 text-caption font-medium text-fg hover:border-line-strong"
										>
											{ref.name}
										</button>
									{/each}
								</div>
							</div>
						{/if}

						{#if selectedMounts.length === 0}
							<div
								class="flex flex-col items-center gap-3 rounded-card border border-dashed border-line bg-surface p-8 text-center"
							>
								<p class="text-label font-medium text-fg">{$t('spaces.mounts.emptyTitle')}</p>
								<p class="max-w-md text-meta text-fg-muted">{$t('spaces.mounts.emptyBody')}</p>
								<Button size="sm" variant="secondary" onclick={() => (addModuleOpen = true)}>
									<Plus size={14} aria-hidden="true" />
									{$t('spaces.actions.addModule')}
								</Button>
							</div>
						{:else}
							<div class="grid grid-cols-1 gap-3 md:grid-cols-2">
								{#each selectedMounts as mount (mount.id)}
									{@const meta = getModuleMeta(mount.module_kind)}
									{@const ModIcon = resolveSpaceIcon(meta.icon)}
									{@const href = resolveMountHref(workspaceId, selectedSpace, mount)}
									{@const linkedSource = mountSourceSpaceName(mount)}
									{@const isDetachingThis = detachingMountId === mount.id}
									<article
										class="flex flex-col justify-between gap-3.5 rounded-card border border-line bg-canvas p-4 motion-safe:transition-colors hover:border-line-strong"
										data-testid={`space-mount-card-${mount.module_kind}`}
									>
										<div class="space-y-2.5">
											<div class="flex items-start justify-between gap-2">
												<div class="flex min-w-0 items-start gap-2.5">
													<span
														class="flex h-9 w-9 shrink-0 items-center justify-center rounded-control bg-surface text-fg"
													>
														<ModIcon size={17} aria-hidden="true" />
													</span>
													<div class="min-w-0">
														<div class="flex flex-wrap items-center gap-1.5">
															<h4 class="truncate text-label font-semibold text-fg">
																{$t(meta.titleKey)}
															</h4>
															<StatusChip
																tone={mount.mount_mode === 'linked'
																	? 'warning'
																	: mount.mount_mode === 'inherited'
																		? 'success'
																		: 'neutral'}
															>
																{$t(`spaces.badges.${mount.mount_mode}`)}
															</StatusChip>
														</div>
														<p class="mt-0.5 text-caption text-fg-muted">
															{$t(meta.descriptionKey)}
														</p>
													</div>
												</div>

												<Switch
													checked={mount.enabled}
													disabled={busyMountId === mount.id}
													aria-label={mount.enabled
														? $t('spaces.actions.pause')
														: $t('spaces.actions.enable')}
													onchange={(event) =>
														void handleToggleMount(mount, event.currentTarget.checked)}
												/>
											</div>

											{#if linkedSource}
												<p class="text-caption text-fg-muted">
													{$t('spaces.mounts.sourceSpace', { values: { name: linkedSource } })}
												</p>
											{/if}

											<div class="flex flex-wrap items-center gap-1.5">
												<StatusChip tone={mount.enabled ? 'success' : 'neutral'}>
													{mount.enabled ? $t('spaces.badges.enabled') : $t('spaces.badges.paused')}
												</StatusChip>
												{#each mount.regions as reg (reg)}
													<span
														class="rounded-control bg-surface px-1.5 py-0.5 text-caption text-fg-muted"
													>
														{regionLabelOf(reg)}
													</span>
												{/each}
												{#if mount.locales.length > 0}
													{#each mount.locales as loc (loc)}
														<span
															class="rounded-control bg-surface px-1.5 py-0.5 text-caption text-fg-muted"
														>
															{localeLabelOf(loc)}
														</span>
													{/each}
												{/if}
											</div>
										</div>

										<div class="flex items-center justify-between gap-2 border-t border-line pt-3">
											<button
												type="button"
												onclick={() => requestDetachMount(mount)}
												disabled={isDetachingThis || detachingMount || busyMountId === mount.id}
												aria-busy={isDetachingThis || undefined}
												class="inline-flex items-center gap-1 rounded-control px-2 py-1 text-caption font-medium text-fg-muted motion-safe:transition-colors hover:bg-danger-soft hover:text-danger disabled:cursor-not-allowed disabled:bg-surface disabled:text-fg-muted"
											>
												<Unplug size={13} aria-hidden="true" />
												{#if isDetachingThis}
													{$t('common.processing')}
												{:else if mount.mount_mode === 'linked'}
													{$t('spaces.actions.detachLinked')}
												{:else}
													{$t('spaces.actions.detach')}
												{/if}
											</button>

											<!-- eslint-disable svelte/no-navigation-without-resolve -- resolved by resolveMountHref -->
											<a
												{href}
												class="inline-flex items-center gap-1 rounded-control border border-line bg-raised px-2.5 py-1 text-caption font-medium text-fg motion-safe:transition-colors hover:border-line-strong hover:bg-surface"
											>
												<span>{$t('spaces.actions.enter')}</span>
												<ArrowRight size={13} aria-hidden="true" />
											</a>
											<!-- eslint-enable svelte/no-navigation-without-resolve -->
										</div>
									</article>
								{/each}
							</div>
						{/if}
					</section>

					<!-- Universal Cross-Object Links Panel -->
					<UniversalLinksPanel
						{workspaceId}
						entityKind="space"
						entityId={selectedSpace.id}
						spaceId={selectedSpace.id}
						spaces={allSpaces}
					/>
				{/if}
			</div>
		</div>
	{/if}
</div>

<AppAssemblyPanel
	bind:open={assemblyModalOpen}
	{workspaceId}
	onclose={() => (assemblyModalOpen = false)}
	oncommitted={handleAssemblyCommitted}
	onpendingcount={(count) => (pendingAssembliesCount = count)}
/>

<PresetPickerModal
	open={presetModalOpen}
	{workspaceId}
	defaultRegion={regionFilter === 'all' ? 'global' : regionFilter}
	onclose={() => (presetModalOpen = false)}
	onapplied={handlePresetApplied}
/>

<SpaceDiyDrawer
	open={drawerOpen}
	mode={drawerMode}
	{workspaceId}
	spaces={allSpaces}
	space={drawerMode === 'edit' ? selectedSpace : null}
	initialParentId={drawerParentId}
	defaultRegion={regionFilter === 'all' ? 'global' : regionFilter}
	onclose={() => (drawerOpen = false)}
	onsaved={handleSpaceSaved}
/>

{#if selectedSpace}
	<AddModuleModal
		open={addModuleOpen}
		{workspaceId}
		space={selectedSpace}
		existingMounts={selectedMounts}
		{allSpaces}
		{allMounts}
		onclose={() => (addModuleOpen = false)}
		onmounted={() => {
			spaceConflictRefs = [];
			mountConflictRefs = [];
		}}
	/>

	<DestructiveDialog
		open={deleteSpaceOpen}
		title={$t('spaces.deleteDialog.title', { values: { name: selectedSpace.name } })}
		confirmLabel={$t('spaces.deleteDialog.confirm')}
		busyLabel={$t('spaces.deleteDialog.busy')}
		busy={deletingSpace}
		onclose={() => (deleteSpaceOpen = false)}
		onconfirm={() => void handleConfirmDeleteSpace()}
		testId="delete-space-dialog"
	>
		<p class="text-support text-fg-muted">{$t('spaces.deleteDialog.body')}</p>
	</DestructiveDialog>
{/if}

{#if detachCandidate}
	{@const candidateMeta = getModuleMeta(detachCandidate.module_kind)}
	<DestructiveDialog
		open={true}
		title={$t('spaces.mounts.detachConfirmTitle', {
			values: { module: $t(candidateMeta.titleKey) }
		})}
		confirmLabel={$t('spaces.mounts.detachConfirmAction')}
		busy={detachingMount}
		onclose={() => (detachCandidate = null)}
		onconfirm={() => {
			if (detachCandidate) void performDetachMount(detachCandidate);
		}}
		testId="detach-mount-dialog"
	>
		<p class="text-support text-fg-muted">{$t('spaces.mounts.detachConfirmBody')}</p>
	</DestructiveDialog>
{/if}
