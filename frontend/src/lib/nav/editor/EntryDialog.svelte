<svelte:options runes />

<script lang="ts">
	import type { Component } from 'svelte';
	import { locale, t } from 'svelte-i18n';
	import AppWindow from '@lucide/svelte/icons/app-window';
	import Bell from '@lucide/svelte/icons/bell';
	import Bot from '@lucide/svelte/icons/bot';
	import Briefcase from '@lucide/svelte/icons/briefcase';
	import Clock from '@lucide/svelte/icons/clock';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import FileText from '@lucide/svelte/icons/file-text';
	import Flag from '@lucide/svelte/icons/flag';
	import Folder from '@lucide/svelte/icons/folder';
	import FolderKanban from '@lucide/svelte/icons/folder-kanban';
	import Globe from '@lucide/svelte/icons/globe';
	import House from '@lucide/svelte/icons/house';
	import Kanban from '@lucide/svelte/icons/kanban';
	import Landmark from '@lucide/svelte/icons/landmark';
	import LayoutList from '@lucide/svelte/icons/layout-list';
	import LayoutTemplate from '@lucide/svelte/icons/layout-template';
	import Link from '@lucide/svelte/icons/link';
	import ListChecks from '@lucide/svelte/icons/list-checks';
	import Puzzle from '@lucide/svelte/icons/puzzle';
	import Repeat from '@lucide/svelte/icons/repeat';
	import Settings from '@lucide/svelte/icons/settings';
	import Sparkles from '@lucide/svelte/icons/sparkles';
	import Star from '@lucide/svelte/icons/star';
	import Table2 from '@lucide/svelte/icons/table-2';
	import Users from '@lucide/svelte/icons/users';
	import Workflow from '@lucide/svelte/icons/workflow';
	import { flowApi } from '#lib/api/flow.js';
	import { formsApi } from '#lib/api/forms.js';
	import { layoutApi } from '#lib/layout/api.js';
	import { layoutSlot, projectDiscovery } from '#lib/plugins/contributions.js';
	import { projectOptionsStore } from '#lib/stores/project-options.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Dialog from '#lib/ui/dialog/Dialog.svelte';
	import SecurityWarning from '#lib/ui/security-warning/SecurityWarning.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import type { SelectOption } from '#lib/ui/select/listbox.js';
	import Switch from '#lib/ui/switch/Switch.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import { builtinInfo } from '../builtins';
	import type { LocaleLabels, NavDoc, NavEntryDoc, NavScope, NavTarget } from '../types';
	import { ICONS, cleanLabels, externalUrlOk, freeBuiltins, targetKinds, uniqueId } from './logic';

	type IconComponent = Component<{ size?: number | string; 'aria-hidden'?: 'true' }>;

	const ICON_COMPONENTS: Record<(typeof ICONS)[number], IconComponent> = {
		house: House,
		bell: Bell,
		'list-checks': ListChecks,
		clock: Clock,
		folder: Folder,
		'folder-kanban': FolderKanban,
		'layout-list': LayoutList,
		kanban: Kanban,
		repeat: Repeat,
		'table-2': Table2,
		'file-text': FileText,
		'app-window': AppWindow,
		settings: Settings,
		workflow: Workflow,
		bot: Bot,
		sparkles: Sparkles,
		landmark: Landmark,
		flag: Flag,
		users: Users,
		briefcase: Briefcase,
		link: Link,
		'external-link': ExternalLink,
		star: Star,
		'layout-template': LayoutTemplate,
		globe: Globe,
		puzzle: Puzzle
	};

	const ICON_LABELS: Record<(typeof ICONS)[number], { zh: string; en: string }> = {
		house: { zh: '主页', en: 'Home' },
		bell: { zh: '通知', en: 'Bell' },
		'list-checks': { zh: '任务清单', en: 'Checklist' },
		clock: { zh: '时间', en: 'Clock' },
		folder: { zh: '文件夹', en: 'Folder' },
		'folder-kanban': { zh: '项目看板', en: 'Project board' },
		'layout-list': { zh: '列表视图', en: 'List view' },
		kanban: { zh: '看板', en: 'Kanban' },
		repeat: { zh: '迭代循环', en: 'Cycle' },
		'table-2': { zh: '数据表', en: 'Table' },
		'file-text': { zh: '文档', en: 'Document' },
		'app-window': { zh: '应用窗口', en: 'App window' },
		settings: { zh: '设置', en: 'Settings' },
		workflow: { zh: '工作流', en: 'Workflow' },
		bot: { zh: '机器人', en: 'Bot' },
		sparkles: { zh: '智能', en: 'Sparkles' },
		landmark: { zh: '治理', en: 'Governance' },
		flag: { zh: '里程碑', en: 'Milestone' },
		users: { zh: '团队成员', en: 'Members' },
		briefcase: { zh: '业务', en: 'Briefcase' },
		link: { zh: '链接', en: 'Link' },
		'external-link': { zh: '外部链接', en: 'External link' },
		star: { zh: '收藏', en: 'Star' },
		'layout-template': { zh: '页面模板', en: 'Layout template' },
		globe: { zh: '站点', en: 'Site' },
		puzzle: { zh: '插件', en: 'Plugin' }
	};

	function iconLabel(name: (typeof ICONS)[number]): string {
		return ICON_LABELS[name]?.[activeLocale] ?? name;
	}

	/**
	 * Adds or edits one entry. The target is chosen with a picker per kind; what the pickers list
	 * is only a convenience, the server checks every target again on save.
	 */
	interface Props {
		open: boolean;
		scope: NavScope;
		/** Workspace id for the workspace navigation, project id for a project navigation. */
		scopeId: string;
		workspaceId: string;
		doc: NavDoc;
		/** The entry being edited; null adds a new one. */
		entry: NavEntryDoc | null;
		/** Known display name of the target when editing an existing entry (e.g. a Flow page title). */
		initialName?: string | null;
		onsave: (entry: NavEntryDoc, name: string | null) => void;
		onclose: () => void;
	}
	let {
		open,
		scope,
		scopeId,
		workspaceId,
		doc,
		entry,
		initialName = null,
		onsave,
		onclose
	}: Props = $props();

	type Kind = NavTarget['kind'];
	const kinds = $derived(targetKinds(scope));
	const activeLocale = $derived<'en' | 'zh'>($locale === 'en' ? 'en' : 'zh');

	let kind = $state<Kind>('builtin');
	let page = $state<string | null>(null);
	let projectId = $state<string | null>(null);
	let formProject = $state<string | null>(null);
	let formId = $state<string | null>(null);
	let flowId = $state<string | null>(null);
	let flowSelectedLabel = $state<string | null>(null);
	let flowQuery = $state('');
	let layoutId = $state<string | null>(null);
	let layoutProblem = $state<string | null>(null);
	let appKey = $state<string | null>(null);
	let url = $state('');
	let labelEn = $state('');
	let labelZh = $state('');
	let icon = $state<string | null>(null);
	let hidden = $state(false);
	let pinned = $state(false);
	let locked = $state(false);
	let otherLocaleOpen = $state(false);

	let forms = $state.raw<SelectOption[]>([]);
	let flowHits = $state.raw<SelectOption[]>([]);
	let layouts = $state.raw<SelectOption[]>([]);
	let apps = $state.raw<SelectOption[]>([]);
	let appsBy = $state.raw<Record<string, { key: string; route: string }>>({});

	// Load the draft from the entry (or blanks) each time the dialog opens.
	$effect(() => {
		if (!open) return;
		const e = entry;
		kind = e?.target.kind ?? 'builtin';
		page = e?.target.kind === 'builtin' ? e.target.page : null;
		projectId = e?.target.kind === 'project' ? e.target.project_id : null;
		formId = e?.target.kind === 'form' ? e.target.form_id : null;
		formProject = scope === 'project' ? scopeId : null;
		flowId = e?.target.kind === 'flow_page' ? e.target.object_id : null;
		flowSelectedLabel = e?.target.kind === 'flow_page' ? (initialName ?? null) : null;
		flowQuery = '';
		layoutId = e?.target.kind === 'layout_page' ? e.target.layout_id : null;
		layoutProblem = null;
		appKey = e?.target.kind === 'plugin_app' ? `${e.target.package_key}\n${e.target.route}` : null;
		url = e?.target.kind === 'external' ? e.target.url : '';
		labelEn = e?.label?.en ?? '';
		labelZh = e?.label?.zh ?? '';
		otherLocaleOpen = activeLocale === 'zh' ? Boolean(labelEn) : Boolean(labelZh);
		icon = e?.icon ?? null;
		hidden = e?.hidden ?? false;
		pinned = e?.pinned ?? false;
		locked = e?.locked ?? false;
		flowHits = [];
	});

	// Preload the existing Flow page title when editing a flow_page entry so it never appears blank.
	$effect(() => {
		if (!open || kind !== 'flow_page' || !flowId) return;
		const id = flowId;
		if (flowSelectedLabel && flowSelectedLabel !== id) return;
		const controller = new AbortController();
		void flowApi
			.getObject(id, {}, controller.signal)
			.then((res) => {
				if (res.code === 0 && res.data && flowId === id) {
					flowSelectedLabel = res.data.title || id;
				}
			})
			.catch(() => {});
		return () => controller.abort();
	});

	// --- pickers ---
	const projectOptions = $derived(
		$projectOptionsStore.items
			.filter((p) => p.workspace_id === workspaceId)
			.map((p) => ({ value: p.id, label: p.name }))
	);
	const builtinOptions = $derived(
		freeBuiltins(doc, scope, entry?.target.kind === 'builtin' ? entry.target.page : undefined).map(
			(p) => ({ value: p, label: $t(builtinInfo(p)?.labelKey ?? p) })
		)
	);

	const flowOptions = $derived.by((): SelectOption[] => {
		if (!flowId) return flowHits;
		if (flowHits.some((hit) => hit.value === flowId)) return flowHits;
		return [{ value: flowId, label: flowSelectedLabel || flowId }, ...flowHits];
	});

	$effect(() => {
		if (!open || kind !== 'form' || !formProject) {
			forms = [];
			return;
		}
		let cancelled = false;
		void formsApi.list(formProject, { per_page: 200 }).then((result) => {
			if (cancelled || result.code !== 0 || !result.data) return;
			forms = result.data.items.map((f) => ({ value: f.id, label: f.name }));
		});
		return () => {
			cancelled = true;
		};
	});

	$effect(() => {
		const q = flowQuery.trim();
		if (!open || kind !== 'flow_page' || q.length < 2) return;
		const controller = new AbortController();
		const timer = setTimeout(() => {
			void flowApi
				.searchObjects(
					workspaceId,
					{
						q,
						object_type: 'page',
						...(scope === 'project' ? { project_id: scopeId } : { all_visible: true })
					},
					controller.signal
				)
				.then((result) => {
					if (result.code !== 0 || !result.data) return;
					flowHits = result.data.items.map((hit) => ({
						value: hit.object.id,
						label: hit.object.title || hit.object.id
					}));
				})
				.catch(() => {});
		}, 300);
		return () => {
			clearTimeout(timer);
			controller.abort();
		};
	});

	$effect(() => {
		if (!open || kind !== 'layout_page') return;
		let cancelled = false;
		void layoutApi
			.listLayouts(scope === 'workspace' ? 'workspace' : 'project', scopeId)
			.then((result) => {
				if (cancelled || result.code !== 0 || !result.data) return;
				layouts = result.data.items
					.filter((l) => l.status === 'active' && !l.installation_id)
					.map((l) => ({ value: l.id, label: l.layout_key }));
			});
		return () => {
			cancelled = true;
		};
	});

	/** A layout must fit the `page` slot; the check is the server's validator. */
	async function chooseLayout(id: string | null) {
		layoutId = id;
		layoutProblem = null;
		if (!id) return;
		const record = await layoutApi.getLayout(id);
		if (record.code !== 0 || !record.data) return;
		const verdict = await layoutApi.validate({ spec: record.data.spec, slot_id: 'page' });
		if (verdict.code === 0 && verdict.data && !verdict.data.valid && layoutId === id)
			layoutProblem = $t('nav.editor.layoutNotPage');
	}

	$effect(() => {
		if (!open || kind !== 'plugin_app' || scope !== 'project') return;
		const current = projectDiscovery(scopeId);
		const stop = current.subscribe((state) => {
			if (state.status !== 'ready') return;
			const layout = layoutSlot(state.items, 'project.view');
			const items = [...layout.inline, ...layout.more, ...layout.hidden];
			apps = items.map((item) => ({
				value: `${item.key}\n${item.contribution.route ?? ''}`,
				label: item.contribution.label
			}));
			appsBy = Object.fromEntries(
				items.map((item) => [
					`${item.key}\n${item.contribution.route ?? ''}`,
					{ key: item.key, route: item.contribution.route ?? '' }
				])
			);
		});
		const release = current.retain();
		return () => {
			stop();
			release();
		};
	});

	// --- validation and result ---
	const urlError = $derived(
		kind === 'external' && url !== '' && !externalUrlOk(url)
			? $t('nav.editor.urlInvalid')
			: undefined
	);
	const target = $derived.by((): { target: NavTarget; name: string | null } | null => {
		switch (kind) {
			case 'builtin':
				return page ? { target: { kind, page }, name: null } : null;
			case 'project': {
				const name = projectOptions.find((p) => p.value === projectId)?.label ?? null;
				return projectId ? { target: { kind, project_id: projectId }, name } : null;
			}
			case 'form': {
				const name = forms.find((f) => f.value === formId)?.label ?? null;
				return formId ? { target: { kind, form_id: formId }, name } : null;
			}
			case 'flow_page': {
				const name = flowOptions.find((f) => f.value === flowId)?.label ?? flowSelectedLabel;
				return flowId ? { target: { kind, object_id: flowId }, name } : null;
			}
			case 'layout_page': {
				const name = layouts.find((l) => l.value === layoutId)?.label ?? null;
				return layoutId && !layoutProblem ? { target: { kind, layout_id: layoutId }, name } : null;
			}
			case 'plugin_app': {
				const app = appKey ? appsBy[appKey] : undefined;
				const name = apps.find((a) => a.value === appKey)?.label ?? null;
				return app ? { target: { kind, package_key: app.key, route: app.route }, name } : null;
			}
			case 'external':
				return externalUrlOk(url) ? { target: { kind, url }, name: null } : null;
		}
	});
	const canSave = $derived(target !== null);

	function save() {
		if (!target) return;
		const labels: LocaleLabels = { en: labelEn, zh: labelZh };
		const base = cleanLabels(labels);
		const id =
			entry?.id ?? uniqueId(doc, base?.en ?? base?.zh ?? target.name ?? target.target.kind);
		onsave({ id, target: target.target, label: base, icon, hidden, pinned, locked }, target.name);
	}

	const kindOptions = $derived(
		kinds.map((k) => ({ value: k, label: $t(`nav.editor.kinds.${k}`) }))
	);
	const projectForFormOptions = $derived(projectOptions);
</script>

<Dialog
	{open}
	title={entry ? $t('nav.editor.editEntry') : $t('nav.editor.addEntry')}
	{onclose}
	size="wide"
	testId="nav-entry-dialog"
>
	<div class="form">
		<Select
			label={$t('nav.editor.kind')}
			value={kind}
			options={kindOptions}
			disabled={entry !== null}
			onchange={(v) => v && (kind = v as Kind)}
		/>

		{#if kind === 'builtin'}
			<Select
				label={$t('nav.editor.builtin')}
				value={page}
				options={builtinOptions}
				onchange={(v) => (page = v)}
			/>
		{:else if kind === 'project'}
			<Select
				label={$t('nav.editor.project')}
				value={projectId}
				options={projectOptions}
				onchange={(v) => (projectId = v)}
			/>
		{:else if kind === 'form'}
			{#if scope === 'workspace'}
				<Select
					label={$t('nav.editor.project')}
					value={formProject}
					options={projectForFormOptions}
					onchange={(v) => {
						formProject = v;
						formId = null;
					}}
				/>
			{/if}
			<Select
				label={$t('nav.editor.form')}
				value={formId}
				options={forms}
				disabled={!formProject}
				onchange={(v) => (formId = v)}
			/>
		{:else if kind === 'flow_page'}
			<TextField
				label={$t('nav.editor.flowSearch')}
				placeholder={$t('uxP4.navEditor.flowSearchPlaceholder')}
				bind:value={flowQuery}
			/>
			<Select
				label={$t('nav.editor.flowPage')}
				value={flowId}
				options={flowOptions}
				onchange={(v) => {
					flowId = v;
					flowSelectedLabel = flowOptions.find((f) => f.value === v)?.label ?? null;
				}}
			/>
		{:else if kind === 'layout_page'}
			<Select
				label={$t('nav.editor.layoutPage')}
				value={layoutId}
				options={layouts}
				error={layoutProblem ?? undefined}
				onchange={(v) => void chooseLayout(v)}
			/>
		{:else if kind === 'plugin_app'}
			<Select
				label={$t('nav.editor.app')}
				value={appKey}
				options={apps}
				onchange={(v) => (appKey = v)}
			/>
		{:else if kind === 'external'}
			<SecurityWarning title={$t('nav.editor.externalTitle')}>
				{$t('nav.editor.externalBody')}
			</SecurityWarning>
			<TextField
				label={$t('nav.editor.url')}
				type="url"
				placeholder="https://example.com"
				bind:value={url}
				error={urlError}
				helper={$t('nav.editor.urlHelper')}
			/>
		{/if}

		<!-- Labels: active locale first, secondary locale under collapsible row -->
		<div class="label-section">
			{#if activeLocale === 'zh'}
				<TextField
					label={$t('uxP4.navEditor.labelPrimary')}
					placeholder={$t('uxP4.navEditor.labelPlaceholder')}
					bind:value={labelZh}
					maxlength={64}
					helper={$t('nav.editor.labelHelper')}
				/>
			{:else}
				<TextField
					label={$t('uxP4.navEditor.labelPrimary')}
					placeholder={$t('uxP4.navEditor.labelPlaceholder')}
					bind:value={labelEn}
					maxlength={64}
					helper={$t('nav.editor.labelHelper')}
				/>
			{/if}

			<details class="other-locale" bind:open={otherLocaleOpen}>
				<summary class="other-locale-summary">{$t('uxP4.navEditor.addOtherLocale')}</summary>
				<div class="other-locale-body">
					{#if activeLocale === 'zh'}
						<TextField
							label={$t('uxP4.navEditor.otherLocaleEn')}
							placeholder={$t('uxP4.navEditor.labelPlaceholder')}
							bind:value={labelEn}
							maxlength={64}
						/>
					{:else}
						<TextField
							label={$t('uxP4.navEditor.otherLocaleZh')}
							placeholder={$t('uxP4.navEditor.labelPlaceholder')}
							bind:value={labelZh}
							maxlength={64}
						/>
					{/if}
				</div>
			</details>
		</div>

		<!-- Visual Lucide Icon Grid -->
		<div class="icon-picker">
			<span class="icon-label" id="nav-entry-icon-label">{$t('uxP4.navEditor.iconLabel')}</span>
			<div
				class="icon-grid"
				role="radiogroup"
				aria-labelledby="nav-entry-icon-label"
				data-testid="nav-icon-grid"
			>
				<button
					type="button"
					role="radio"
					class="icon-cell icon-none"
					class:selected={icon === null}
					aria-checked={icon === null}
					onclick={() => (icon = null)}
				>
					{$t('uxP4.navEditor.iconNone')}
				</button>
				{#each ICONS as name (name)}
					{@const Glyph = ICON_COMPONENTS[name]}
					{@const label = iconLabel(name)}
					<button
						type="button"
						role="radio"
						class="icon-cell"
						class:selected={icon === name}
						title={label}
						aria-label={label}
						aria-checked={icon === name}
						data-icon-option={name}
						onclick={() => (icon = name)}
					>
						<Glyph size={16} aria-hidden="true" />
					</button>
				{/each}
			</div>
		</div>

		<div class="switches">
			<Switch bind:checked={hidden} label={$t('nav.editor.hidden')} />
			<Switch bind:checked={pinned} label={$t('nav.editor.pinned')} />
			<Switch bind:checked={locked} label={$t('nav.editor.locked')} />
		</div>
		<p class="note">{$t('nav.editor.lockedNote')}</p>
		{#if !canSave}
			<p class="note" data-nav-entry-hint>{$t('nav.editor.chooseTarget')}</p>
		{/if}
	</div>
	{#snippet actions()}
		<Button variant="text" onclick={onclose}>{$t('nav.editor.cancel')}</Button>
		<Button variant="primary" disabled={!canSave} onclick={save}>{$t('nav.editor.apply')}</Button>
	{/snippet}
</Dialog>

<style>
	.form {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-6);
	}
	.label-section {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
	}
	.other-locale {
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-sm);
		padding: var(--rf-space-3) var(--rf-space-4);
		background: var(--rf-bg);
	}
	.other-locale-summary {
		cursor: pointer;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-medium);
	}
	.other-locale-body {
		margin-top: var(--rf-space-3);
	}
	.icon-picker {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.icon-label {
		color: var(--rf-text);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-medium);
	}
	.icon-grid {
		display: grid;
		grid-template-columns: repeat(auto-fill, minmax(40px, 1fr));
		gap: var(--rf-space-2);
	}
	.icon-cell {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		height: 36px;
		padding: 0 var(--rf-space-2);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface-white);
		color: var(--rf-secondary);
		font-family: inherit;
		font-size: var(--rf-size-meta);
		cursor: pointer;
		transition:
			background-color var(--rf-duration-fast) var(--rf-ease-standard),
			border-color var(--rf-duration-fast) var(--rf-ease-standard),
			color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.icon-cell:hover {
		background: var(--rf-hover);
		color: var(--rf-text);
	}
	.icon-cell.selected {
		border-color: var(--rf-primary);
		background: var(--rf-selected);
		color: var(--rf-text);
	}
	.icon-none {
		grid-column: span 2;
		font-weight: var(--rf-weight-medium);
	}
	.switches {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-8);
	}
	.note {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
	}
</style>
