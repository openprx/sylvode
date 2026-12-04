<script lang="ts">
	import { onMount } from 'svelte';
	import { t } from 'svelte-i18n';
	import Activity from '@lucide/svelte/icons/activity';
	import ArrowLeft from '@lucide/svelte/icons/arrow-left';
	import ArrowUpRight from '@lucide/svelte/icons/arrow-up-right';
	import ChevronsUpDown from '@lucide/svelte/icons/chevrons-up-down';
	import Compass from '@lucide/svelte/icons/compass';
	import GitBranch from '@lucide/svelte/icons/git-branch';
	import Inbox from '@lucide/svelte/icons/inbox';
	import LayoutDashboard from '@lucide/svelte/icons/layout-dashboard';
	import Package from '@lucide/svelte/icons/package';
	import Puzzle from '@lucide/svelte/icons/puzzle';
	import Settings from '@lucide/svelte/icons/settings';
	import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
	import Terminal from '@lucide/svelte/icons/terminal';
	import User from '@lucide/svelte/icons/user';
	import Users from '@lucide/svelte/icons/users';
	import Webhook from '@lucide/svelte/icons/webhook';
	import Workflow from '@lucide/svelte/icons/workflow';
	import { goto } from '$app/navigation';
	import '#lib/ui/foundations/visually-hidden.css';
	import { roving } from '#lib/ui/foundations/roving.js';
	import { defaultColumnApis } from '../column/column-apis';
	import { ColumnData } from '../column/column-data.svelte';
	import { columnWidth, isNarrowWindow } from '../column/layout';
	import ScopeMenu from '../column/ScopeMenu.svelte';
	import { PERSONAL_SCOPE, type ScopeKey } from '../destinations';
	import type { RouteContext } from '../route-map';
	import type { ShellState } from '../shell-state.svelte';
	import type { SettingsViewer } from '../settings-sections';
	import { closeTarget, settingsNavModel } from './frame';

	interface Props {
		ctx: RouteContext;
		shell: ShellState;
		viewer: SettingsViewer;
		/** Window width in px, as for the secondary column. */
		windowWidth: number;
		/** Workspace list loader shared with the column; created here when absent. */
		data?: ColumnData;
		/** Navigation; defaults to `goto`. */
		onnavigate?: (href: string) => void;
	}
	let {
		ctx,
		shell,
		viewer,
		windowWidth,
		data = new ColumnData(defaultColumnApis),
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- the caller builds the full path
		onnavigate = (href) => void goto(href)
	}: Props = $props();

	const narrow = $derived(isNarrowWindow(windowWidth));
	const model = $derived(settingsNavModel(viewer, ctx));
	let chooseOpen = $state(false);
	let chooseAnchor = $state<HTMLElement | null>(null);

	const WORKSPACE_SECTION_PATHS: Record<string, string> = {
		general: '/settings',
		members: '/members',
		drafts: '/settings/drafts',
		webhooks: '/webhooks',
		connections: '/connections',
		workflows: '/workflows',
		flow: '/settings/flow',
		navigation: '/settings/navigation',
		installations: '/settings/installations'
	};

	const backHref = $derived.by(() => {
		if (viewer.project) {
			return `/workspace/${encodeURIComponent(viewer.project.workspaceId)}/projects/${encodeURIComponent(viewer.project.id)}`;
		}
		return closeTarget(shell.settingsReturn);
	});
	const backLabel = $derived.by(() => {
		if (viewer.project) return $t('uxP4.settings.backToProject');
		if (shell.scope === PERSONAL_SCOPE || !viewer.workspace) return $t('uxP4.settings.backToHome');
		return $t('uxP4.settings.backToWorkspace');
	});
	const currentScopeLabel = $derived.by(() => {
		if (shell.scope === PERSONAL_SCOPE || !viewer.workspace) {
			return $t('uxP4.settings.personalScope');
		}
		return viewer.workspace.name || $t('shell.sections.chooseWorkspace');
	});
	const showNonAdminNote = $derived(
		!viewer.project && Boolean(viewer.workspace) && !viewer.workspaceAdmin
	);

	onMount(() => void data.loadWorkspaces());

	function follow() {
		if (narrow) shell.showContent();
	}

	function toggleScopeMenu(anchor: HTMLElement | null) {
		chooseAnchor = anchor;
		chooseOpen = !chooseOpen;
	}

	function selectScope(next: ScopeKey) {
		chooseOpen = false;
		shell.setScope(next);
		if (ctx.settings?.group === 'workspace' || ctx.settings?.group === 'project') {
			if (next === PERSONAL_SCOPE) {
				onnavigate('/settings');
			} else {
				const ws = encodeURIComponent(next);
				const suffix =
					ctx.settings.group === 'workspace'
						? (WORKSPACE_SECTION_PATHS[ctx.settings.section] ?? '/settings')
						: '/settings';
				onnavigate(`/workspace/${ws}${suffix}`);
			}
		}
	}
</script>

<nav
	class="settings"
	aria-label={$t('shell.destinations.settings')}
	data-shell="settings-column"
	style:width={narrow ? '100%' : `${columnWidth(windowWidth)}px`}
>
	<div class="top">
		<button
			type="button"
			class="back-btn"
			data-shell="close-settings"
			aria-label={$t('shell.settings.close')}
			onclick={() => onnavigate(backHref)}
		>
			<ArrowLeft size={15} aria-hidden="true" />
			<span>{backLabel}</span>
		</button>
		{#if !viewer.project}
			<button
				type="button"
				class="workspace-switcher"
				data-shell="settings-workspace-switcher"
				aria-label={$t('uxP4.settings.switchWorkspace')}
				aria-haspopup="menu"
				aria-expanded={chooseOpen}
				onclick={(e) => toggleScopeMenu(e.currentTarget)}
			>
				<span class="switcher-label">{currentScopeLabel}</span>
				<ChevronsUpDown size={14} aria-hidden="true" />
			</button>
			{#if showNonAdminNote}
				<p class="admin-note" data-settings-non-admin>
					{$t('uxP4.settings.workspaceAdminOnly')}
				</p>
			{/if}
		{/if}
	</div>
	<div
		class="groups"
		use:roving={{
			selector: '[data-settings-section], [data-settings-choose]',
			orientation: 'vertical',
			loop: false
		}}
	>
		{#each model as group (group.id)}
			<section class="group" data-settings-group={group.id}>
				<h2 class="caption">
					{$t(group.labelKey)}
					{#if group.caption}<span class="sub">{group.caption}</span>{/if}
				</h2>
				{#if group.chooseWorkspace}
					<button
						type="button"
						class="item"
						data-settings-choose
						aria-haspopup="menu"
						aria-expanded={chooseOpen}
						onclick={(e) => toggleScopeMenu(e.currentTarget)}
					>
						{$t('shell.sections.chooseWorkspace')}
					</button>
				{:else}
					<ul class="list">
						{#each group.sections as section, index (section.id)}
							{@const prevSubgroup = index > 0 ? group.sections[index - 1]?.subgroupKey : undefined}
							{#if section.subgroupKey && section.subgroupKey !== prevSubgroup}
								<li class="subgroup" class:first={index === 0} aria-hidden="true">
									{$t(section.subgroupKey)}
								</li>
							{/if}
							<li>
								<!-- eslint-disable svelte/no-navigation-without-resolve -- hrefs are built by the shell -->
								<a
									class="item"
									class:indented={Boolean(section.subgroupKey)}
									class:selected={section.selected}
									href={section.href}
									data-settings-section={section.id}
									aria-current={section.selected ? 'page' : undefined}
									onclick={follow}
								>
									{#if section.icon === 'sliders'}
										<SlidersHorizontal size={15} aria-hidden="true" />
									{:else if section.icon === 'terminal'}
										<Terminal size={15} aria-hidden="true" />
									{:else if section.icon === 'inbox'}
										<Inbox size={15} aria-hidden="true" />
									{:else if section.icon === 'webhook'}
										<Webhook size={15} aria-hidden="true" />
									{:else if section.icon === 'compass'}
										<Compass size={15} aria-hidden="true" />
									{:else if section.icon === 'puzzle'}
										<Puzzle size={15} aria-hidden="true" />
									{:else if section.icon === 'user'}
										<User size={15} aria-hidden="true" />
									{:else if section.icon === 'package'}
										<Package size={15} aria-hidden="true" />
									{:else if section.icon === 'users'}
										<Users size={15} aria-hidden="true" />
									{:else if section.icon === 'activity'}
										<Activity size={15} aria-hidden="true" />
									{:else if section.icon === 'git-branch'}
										<GitBranch size={15} aria-hidden="true" />
									{:else if section.icon === 'workflow'}
										<Workflow size={15} aria-hidden="true" />
									{:else if section.icon === 'layout-dashboard'}
										<LayoutDashboard size={15} aria-hidden="true" />
									{:else if section.icon === 'settings'}
										<Settings size={15} aria-hidden="true" />
									{/if}
									<span class="label">{$t(section.labelKey)}</span>
									{#if section.external}
										<ArrowUpRight size={14} aria-hidden="true" />
										<span class="ui-sr-only">{$t('shell.settings.leavesSettings')}</span>
									{/if}
								</a>
								<!-- eslint-enable svelte/no-navigation-without-resolve -->
							</li>
						{/each}
					</ul>
				{/if}
			</section>
		{/each}
	</div>
</nav>
<ScopeMenu
	open={chooseOpen}
	anchor={chooseAnchor}
	scope={shell.scope}
	workspaces={data.workspaces}
	onclose={() => (chooseOpen = false)}
	onselect={selectScope}
	onretry={() => void data.loadWorkspaces(true)}
/>

<style>
	.settings {
		display: flex;
		flex-direction: column;
		flex: none;
		gap: var(--rf-space-5);
		box-sizing: border-box;
		min-height: 0;
		padding: var(--rf-space-6) var(--rf-space-6) var(--rf-space-7);
		background: var(--rf-nav);
		border-inline-end: var(--rf-border-width) solid var(--rf-line);
		font-family: var(--rf-font-sans-stack);
	}
	.top {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
	}
	.back-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		width: fit-content;
		padding: var(--rf-space-2) var(--rf-space-3);
		border: 0;
		border-radius: var(--rf-radius-sm);
		background: transparent;
		color: var(--rf-secondary);
		font-family: inherit;
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-medium);
		cursor: pointer;
		transition:
			background-color var(--rf-duration-fast) var(--rf-ease-standard),
			color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.back-btn:hover {
		background: var(--rf-hover-nav);
		color: var(--rf-text);
	}
	.back-btn:focus-visible,
	.workspace-switcher:focus-visible {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: -1px;
	}
	.workspace-switcher {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-2);
		width: 100%;
		min-height: 34px;
		padding: var(--rf-space-2) var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface-white);
		color: var(--rf-text);
		font-family: inherit;
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-medium);
		cursor: pointer;
		transition: background-color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.workspace-switcher:hover {
		background: var(--rf-hover-nav);
	}
	.switcher-label {
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.admin-note {
		margin: 0;
		padding: var(--rf-space-2) var(--rf-space-3);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-bg);
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
	}
	.groups {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-8);
		flex: 1;
		min-height: 0;
		overflow-y: auto;
	}
	.group {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
	}
	.caption {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
		margin: 0;
		padding: 0 var(--rf-space-4) var(--rf-space-4);
		border-bottom: var(--rf-border-width) solid var(--rf-line);
		color: var(--rf-text);
		font-size: var(--rf-size-body);
		line-height: var(--rf-leading-body-tight);
		font-weight: var(--rf-weight-semibold);
	}
	.sub {
		display: inline-flex;
		align-items: center;
		padding: var(--rf-space-1) var(--rf-space-3);
		border-radius: var(--rf-radius-chip);
		background: var(--rf-selected);
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		font-weight: var(--rf-weight-medium);
	}
	.list {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.subgroup {
		margin-top: var(--rf-space-5);
		padding: var(--rf-space-5) var(--rf-space-4) var(--rf-space-2);
		border-top: var(--rf-border-width) solid var(--rf-line);
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		font-weight: var(--rf-weight-semibold);
	}
	.subgroup.first {
		margin-top: var(--rf-space-1);
		padding-top: var(--rf-space-1);
		border-top: 0;
	}
	.item {
		position: relative;
		display: flex;
		align-items: center;
		gap: var(--rf-space-3);
		width: 100%;
		min-height: 36px;
		box-sizing: border-box;
		padding: var(--rf-space-3) var(--rf-space-4);
		border: 0;
		border-radius: var(--rf-radius-sm);
		background: transparent;
		color: var(--rf-secondary);
		font-family: inherit;
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
		font-weight: var(--rf-weight-regular);
		text-align: start;
		text-decoration: none;
		cursor: pointer;
		transition:
			background-color var(--rf-duration-fast) var(--rf-ease-standard),
			color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.item.indented {
		padding-inline-start: var(--rf-space-5);
	}
	.item :global(svg) {
		flex: none;
		color: var(--rf-secondary);
		transition: color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.item:hover {
		background: var(--rf-hover-nav);
		color: var(--rf-text);
	}
	.item:hover :global(svg) {
		color: var(--rf-text);
	}
	.item.selected {
		background: var(--rf-selected);
		color: var(--rf-text);
		font-weight: var(--rf-weight-medium);
	}
	.item.selected :global(svg) {
		color: var(--rf-text);
	}
	.item.selected::before {
		content: '';
		position: absolute;
		inset-inline-start: 0;
		inset-block: var(--rf-space-4);
		width: 3px;
		border-radius: var(--rf-radius-full);
		background: var(--rf-primary);
	}
	.item:focus-visible {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: -1px;
	}
	.label {
		flex: 1;
		min-width: 0;
	}
	@media (pointer: coarse) {
		.item {
			min-height: var(--rf-touch-target);
		}
	}
</style>
