<script lang="ts">
	import { untrack } from 'svelte';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import { t } from 'svelte-i18n';
	import {
		ChevronRight,
		Kanban,
		LayoutDashboard,
		ListChecks,
		Repeat,
		TableProperties,
		Globe,
		AppWindow,
		Settings,
		Pin,
		PinOff
	} from '@lucide/svelte';
	import { spacesStore } from '#lib/spaces/store.svelte.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import { workspaceHomeNames } from '#lib/workspace/home.js';
	import {
		getPreferredProjectView,
		setPreferredProjectView,
		type ProjectDefaultView
	} from '#lib/project/preferred-view.js';
	import { toast } from '#lib/stores/toast.js';
	import { get } from 'svelte/store';

	interface Props {
		workspaceId: string;
		projectId: string;
		isAdmin?: boolean;
	}

	let { workspaceId, projectId, isAdmin = false }: Props = $props();

	$effect(() => {
		const ws = workspaceId;
		if (!ws) return;
		untrack(() => {
			void spacesStore.load(ws);
		});
	});

	const spacesState = $derived(spacesStore.state(workspaceId));
	const currentSpace = $derived(spacesState.spaces.find((s) => s.id === projectId) ?? null);
	const enabledMountKinds = $derived(
		spacesState.status === 'ready' && currentSpace
			? new Set(
					spacesState.mounts
						.filter((m) => m.space_id === projectId && m.enabled)
						.map((m) => m.module_kind)
				)
			: null
	);

	const projectOption = $derived(
		$projectOptionsStore.items.find((p) => p.id === projectId) ?? null
	);
	const workspaceName = $derived(
		projectOption?.workspace_name ||
			$projectOptionsStore.items.find((p) => p.workspace_id === workspaceId)?.workspace_name ||
			$workspaceHomeNames[workspaceId] ||
			''
	);
	const projectName = $derived(currentSpace?.name || projectOption?.name || '');
	const isFormProject = $derived(projectOption?.type_key === 'custom_form');

	const pathname = $derived(page.url.pathname.replace(/\/+$/, ''));
	const basePath = $derived(
		resolve('/(app)/workspace/[workspaceId]/projects/[projectId]', {
			workspaceId,
			projectId
		}).replace(/\/+$/, '')
	);

	const activeTab = $derived.by((): string | null => {
		if (pathname === basePath) return 'overview';
		if (pathname === `${basePath}/board` || pathname.startsWith(`${basePath}/board/`))
			return 'board';
		if (pathname === `${basePath}/issues` || pathname.startsWith(`${basePath}/issues/`))
			return 'issues';
		if (pathname === `${basePath}/cycles` || pathname.startsWith(`${basePath}/cycles/`))
			return 'cycles';
		if (pathname === `${basePath}/forms` || pathname.startsWith(`${basePath}/forms/`))
			return 'forms';
		if (pathname === `${basePath}/apps` || pathname.startsWith(`${basePath}/apps/`)) return 'apps';
		if (pathname === `${basePath}/sites` || pathname.startsWith(`${basePath}/sites/`))
			return 'sites';
		if (pathname === `${basePath}/settings` || pathname.startsWith(`${basePath}/settings/`))
			return 'settings';
		return null;
	});

	let preferredView = $derived<ProjectDefaultView | null>(getPreferredProjectView(projectId));

	const pinnableTab = $derived<ProjectDefaultView | null>(
		activeTab === 'overview' ||
			activeTab === 'board' ||
			activeTab === 'issues' ||
			activeTab === 'cycles' ||
			activeTab === 'forms'
			? activeTab
			: null
	);

	const isCurrentDefault = $derived.by(() => {
		if (!pinnableTab) return false;
		if (pinnableTab === 'overview') return preferredView === null || preferredView === 'overview';
		return preferredView === pinnableTab;
	});

	interface TabDef {
		id: string;
		labelKey: string;
		href: string;
		icon: typeof LayoutDashboard;
	}

	const tabs = $derived.by((): TabDef[] => {
		const list: TabDef[] = [
			{
				id: 'overview',
				labelKey: 'shell.projectNav.overview',
				href: `${basePath}?view=overview`,
				icon: LayoutDashboard
			}
		];
		const showBoard = enabledMountKinds ? enabledMountKinds.has('board') : !isFormProject;
		const showIssues = enabledMountKinds ? enabledMountKinds.has('work_items') : !isFormProject;
		const showCycles = enabledMountKinds ? enabledMountKinds.has('sprints') : !isFormProject;
		const showForms = enabledMountKinds
			? enabledMountKinds.has('forms') || enabledMountKinds.has('form')
			: true;
		const showApps = enabledMountKinds ? enabledMountKinds.has('installation') : true;
		const showSites = enabledMountKinds ? enabledMountKinds.has('site') : true;

		if (showBoard) {
			list.push({
				id: 'board',
				labelKey: 'shell.projectNav.board',
				href: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/board', {
					workspaceId,
					projectId
				}),
				icon: Kanban
			});
		}
		if (showIssues) {
			list.push({
				id: 'issues',
				labelKey: 'shell.projectNav.issues',
				href: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues', {
					workspaceId,
					projectId
				}),
				icon: ListChecks
			});
		}
		if (showCycles) {
			list.push({
				id: 'cycles',
				labelKey: 'shell.projectNav.cycles',
				href: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/cycles', {
					workspaceId,
					projectId
				}),
				icon: Repeat
			});
		}
		if (showForms) {
			list.push({
				id: 'forms',
				labelKey: 'shell.projectNav.forms',
				href: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
					workspaceId,
					projectId
				}),
				icon: TableProperties
			});
		}
		if (showApps) {
			list.push({
				id: 'apps',
				labelKey: 'shell.projectNav.apps',
				href: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/apps', {
					workspaceId,
					projectId
				}),
				icon: AppWindow
			});
		}
		if (showSites) {
			list.push({
				id: 'sites',
				labelKey: 'shell.projectNav.sites',
				href: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/sites', {
					workspaceId,
					projectId
				}),
				icon: Globe
			});
		}
		if (isAdmin) {
			list.push({
				id: 'settings',
				labelKey: 'shell.projectNav.settings',
				href: resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/settings', {
					workspaceId,
					projectId
				}),
				icon: Settings
			});
		}
		return list;
	});

	function toggleDefaultView() {
		if (!pinnableTab) return;
		const translate = get(t);
		if (isCurrentDefault && pinnableTab !== 'overview') {
			setPreferredProjectView(projectId, null);
			preferredView = null;
			toast.success(translate('overview.defaultViewReset'));
		} else {
			setPreferredProjectView(projectId, pinnableTab);
			preferredView = pinnableTab === 'overview' ? null : pinnableTab;
			const tab = tabs.find((item) => item.id === pinnableTab);
			const label = tab ? translate(tab.labelKey) : pinnableTab;
			toast.success(translate('overview.defaultViewSaved', { values: { view: label } }));
		}
	}
</script>

<div class="mb-5 border-b border-line pb-2" data-testid="project-workspace-nav">
	<div class="mb-2.5 flex flex-wrap items-center justify-between gap-2">
		<nav
			class="flex min-w-0 items-center gap-1.5 text-meta text-fg-muted"
			aria-label={$t('overview.breadcrumbLabel')}
		>
			<a
				href={resolve('/(app)/workspace/[workspaceId]', { workspaceId })}
				class="truncate rounded px-1.5 py-0.5 motion-safe:transition-colors hover:bg-surface hover:text-fg"
			>
				{workspaceName || $t('shell.column.scope.workspace')}
			</a>
			<ChevronRight class="h-3.5 w-3.5 shrink-0" aria-hidden={true} />
			<span class="truncate font-semibold text-fg">
				{projectName || $t('project.title')}
			</span>
		</nav>

		{#if pinnableTab && !isFormProject}
			<button
				type="button"
				onclick={toggleDefaultView}
				class="inline-flex items-center gap-1.5 rounded-control border border-line bg-raised px-2.5 py-1 text-caption font-medium motion-safe:transition-colors hover:border-line-strong hover:bg-surface {isCurrentDefault
					? 'text-fg'
					: 'text-fg-muted'}"
			>
				{#if isCurrentDefault}
					<Pin class="h-3.5 w-3.5 text-fg" aria-hidden={true} />
					<span>{$t('overview.pinnedDefaultView')}</span>
				{:else}
					<PinOff class="h-3.5 w-3.5" aria-hidden={true} />
					<span>{$t('overview.pinDefaultView')}</span>
				{/if}
			</button>
		{/if}
	</div>

	<nav
		class="-mb-2 flex items-center gap-1 overflow-x-auto pb-0"
		aria-label={$t('shell.column.projects.current')}
	>
		{#each tabs as tab (tab.id)}
			{@const Icon = tab.icon}
			{@const active = activeTab === tab.id}
			<!-- eslint-disable svelte/no-navigation-without-resolve -->
			<a
				href={tab.href}
				aria-current={active ? 'page' : undefined}
				class="inline-flex shrink-0 items-center gap-1.5 border-b-2 px-3 py-2 text-support font-medium motion-safe:transition-colors {active
					? 'border-fg text-fg'
					: 'border-transparent text-fg-muted hover:border-line-strong hover:text-fg'}"
			>
				<Icon class="h-4 w-4 shrink-0" aria-hidden={true} />
				<span>{$t(tab.labelKey)}</span>
			</a>
			<!-- eslint-enable svelte/no-navigation-without-resolve -->
		{/each}
	</nav>
</div>
