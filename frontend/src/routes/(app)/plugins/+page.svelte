<svelte:options runes />

<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import ArrowUpRight from '@lucide/svelte/icons/arrow-up-right';
	import Store from '@lucide/svelte/icons/store';
	import { apiClient } from '#lib/api/client.js';
	import {
		pluginLibraryApi,
		type LibraryProject,
		type PersonalPluginPackage,
		type PluginUploadV3
	} from '#lib/api/plugin-packages.js';
	import { workspacesApi } from '#lib/api/workspaces.js';
	import PersonalPluginVersion from '#lib/components/plugins/PersonalPluginVersion.svelte';
	import { listPersonalDrafts } from '#lib/plugins/creator/personal-drafts.js';
	import { readPluginUpload } from '#lib/plugins/upload.js';
	import { PERSONAL_SCOPE } from '#lib/shell/destinations.js';
	import { browserStorage, parseShellFile, readJson, shellStateKey } from '#lib/shell/storage.js';
	import { authStore } from '#lib/stores/auth.js';
	import Button from '#lib/ui/button/Button.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { randomUuid } from '#lib/utils/uuid.js';

	let activeWorkspaceId = $state<string | null>(null);
	let legacyEnabled = $state(false);
	let packages = $state<PersonalPluginPackage[]>([]);
	let projects = $state<LibraryProject[]>([]);
	let drafts = $state<ReturnType<typeof listPersonalDrafts>>([]);
	let loading = $state(true);
	let importing = $state(false);
	let importError = $state('');
	let importNotice = $state('');
	let upload = $state<PluginUploadV3 | null>(null);
	let importBusy = $state(false);
	let selection = 0;
	let generation = 0;
	let active = true;

	const marketHref = $derived(
		activeWorkspaceId
			? resolve('/(app)/workspace/[workspaceId]/market', { workspaceId: activeWorkspaceId })
			: resolve('/(app)/workspace')
	);

	function preferredWorkspaceId(): string | null {
		const userId = get(authStore).user?.id ?? null;
		if (!userId) return null;
		const file = parseShellFile(readJson(browserStorage('local'), shellStateKey(userId)));
		if (file.scope && file.scope !== PERSONAL_SCOPE) return file.scope;
		return file.lastWorkspaceId ?? null;
	}

	async function loadActiveWorkspace(): Promise<void> {
		const preferred = preferredWorkspaceId();
		const res = await workspacesApi.list().catch(() => null);
		if (!active) return;
		const items = res && res.code === 0 && res.data ? res.data.items : [];
		if (preferred && items.some((w) => w.id === preferred)) {
			activeWorkspaceId = preferred;
		} else if (items.length > 0) {
			activeWorkspaceId = items[0].id;
		} else {
			activeWorkspaceId = preferred;
		}
	}

	onMount(() => {
		const signal = apiClient.authSessionSignal();
		const clear = () => {
			active = false;
			generation++;
			legacyEnabled = false;
			packages = projects = drafts = [];
			upload = null;
			loading = false;
		};
		signal.addEventListener('abort', clear, { once: true });
		const actor = apiClient.getAuthPrincipal();
		void loadActiveWorkspace();
		if (actor) {
			drafts = listPersonalDrafts(actor);
			void refresh();
		} else clear();
		return () => {
			clear();
			signal.removeEventListener('abort', clear);
		};
	});

	async function refresh() {
		if (!active) return;
		const request = ++generation;
		const result = await pluginLibraryApi.list().catch(() => null);
		if (request !== generation) return;
		loading = false;
		if (result && result.code === 0 && result.data) {
			legacyEnabled = true;
			packages = result.data.items;
			projects = result.data.projects;
		} else {
			legacyEnabled = false;
			packages = [];
			projects = [];
		}
	}

	async function selectFile(event: Event) {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		const request = ++selection;
		importNotice = importError = '';
		upload = null;
		input.value = '';
		if (!file) return;
		try {
			const candidate = await readPluginUpload(file);
			if (active && request === selection) upload = candidate;
		} catch {
			if (active && request === selection) importError = 'plugins.badPackage';
		}
	}

	async function saveImport() {
		if (!active || !upload || importBusy) return;
		importBusy = true;
		importNotice = importError = '';
		const result = await pluginLibraryApi.save(upload);
		if (!active) return;
		if (result.code === 0 && result.data) {
			upload = null;
			importNotice = 'plugins.library.saved';
			await refresh();
		} else importError = 'plugins.library.saveFailed';
		importBusy = false;
	}
</script>

<div class="legacy-page" data-testid="legacy-plugins-page">
	<section class="redirect-banner" data-testid="legacy-plugins-redirect-banner">
		<div class="banner-body">
			<span class="banner-icon" aria-hidden="true">
				<Store size={20} strokeWidth={1.75} />
			</span>
			<div class="banner-copy">
				<h1 class="banner-title">{$t('uxPluginsNav.legacyLibrary.bannerTitle')}</h1>
				<p class="banner-desc">{$t('uxPluginsNav.legacyLibrary.bannerBody')}</p>
			</div>
		</div>
		<div class="banner-action">
			<Button variant="primary" onclick={() => void goto(marketHref)}>
				<span>
					{activeWorkspaceId
						? $t('uxPluginsNav.legacyLibrary.goToMarket')
						: $t('uxPluginsNav.legacyLibrary.chooseWorkspace')}
				</span>
				<ArrowUpRight size={15} strokeWidth={1.75} aria-hidden="true" />
			</Button>
		</div>
	</section>

	{#if drafts.length}
		<section aria-labelledby="personal-drafts" class="section-block">
			<h2 id="personal-drafts" class="section-heading">{$t('plugins.library.drafts')}</h2>
			<ul class="draft-list">
				{#each drafts as entry (`${entry.templateId}:${entry.id}`)}
					<li class="draft-row">
						<span class="draft-name"
							>{entry.draft.name || $t('plugins.library.untitled')} · v{entry.draft.version}</span
						>
						<a
							href={resolve(
								`/(app)/plugins/creator?draft=${encodeURIComponent(entry.id)}&template=${entry.templateId}`
							)}
							aria-label={$t('plugins.library.editNamed', {
								values: { name: entry.draft.name || $t('plugins.library.untitled') }
							})}
							class="draft-link">{$t('plugins.library.edit')}</a
						>
					</li>
				{/each}
			</ul>
		</section>
	{/if}

	{#if !loading && !legacyEnabled}
		<TipBar tone="neutral">{$t('uxPluginsNav.legacyLibrary.unavailableNote')}</TipBar>
	{:else if legacyEnabled}
		<section class="legacy-panel" aria-labelledby="legacy-library-heading">
			<header class="legacy-head">
				<div>
					<h2 id="legacy-library-heading" class="section-heading">
						{$t('uxPluginsNav.legacyLibrary.legacySection')}
					</h2>
					<p class="legacy-summary">{$t('plugins.library.summary')}</p>
				</div>
				<div class="legacy-actions">
					<Button
						variant="secondary"
						size="sm"
						aria-expanded={importing}
						onclick={() => {
							importing = !importing;
						}}>{$t('plugins.library.import')}</Button
					>
					<Button
						variant="secondary"
						size="sm"
						onclick={() => goto(resolve(`/(app)/plugins/creator?draft=${randomUuid()}`))}
						>{$t('plugins.creator.launch')}</Button
					>
					<Button
						variant="secondary"
						size="sm"
						onclick={() =>
							goto(
								resolve(
									`/(app)/plugins/creator?draft=${randomUuid()}&template=ui_view&slot=project.view`
								)
							)}>{$t('plugins.creatorV3.newUiView')}</Button
					>
				</div>
			</header>

			{#if importing}
				<section aria-label={$t('plugins.library.import')} class="import-box">
					<label class="import-label">
						{$t('plugins.packageFile')}
						<input
							type="file"
							accept=".json,application/json"
							disabled={importBusy}
							onchange={selectFile}
						/>
					</label>
					{#if upload}
						<div class="upload-preview">
							<p class="upload-title">{upload.manifest.name} · v{upload.manifest.version}</p>
							<p class="upload-meta">{upload.manifest.key} · {upload.manifest.publisher}</p>
							<p class="upload-meta">
								{$t('plugins.layoutV3.installSummary', {
									values: {
										count: upload.manifest.contributions.length,
										reads: upload.manifest.reads.length
									}
								})}
							</p>
							<p class="upload-meta">{$t(`plugins.layoutV3.profile.${upload.manifest.profile}`)}</p>
							<Button variant="primary" size="sm" loading={importBusy} onclick={saveImport}
								>{$t('plugins.library.save')}</Button
							>
						</div>
					{/if}
					{#if importError}
						<TipBar tone="danger">{$t(importError)}</TipBar>
					{/if}
					{#if importNotice}
						<TipBar tone="neutral">{$t(importNotice)}</TipBar>
					{/if}
				</section>
			{/if}

			<div class="versions-list">
				<h3 class="subsection-heading">{$t('plugins.library.versions')}</h3>
				{#if !packages.length}
					<p class="legacy-summary">{$t('plugins.library.empty')}</p>
				{/if}
				{#each packages as item (item.id)}
					<PersonalPluginVersion {item} {projects} onChanged={refresh} />
				{/each}
			</div>
		</section>
	{/if}
</div>

<style>
	.legacy-page {
		margin: 0 auto;
		max-width: 960px;
		padding: var(--rf-space-8) var(--rf-space-6);
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-6);
		font-family: var(--rf-font-sans-stack);
		color: var(--rf-text);
	}
	.redirect-banner {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line-strong);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.banner-body {
		display: flex;
		align-items: flex-start;
		gap: var(--rf-space-4);
		min-width: 0;
		flex: 1 1 320px;
	}
	.banner-icon {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 40px;
		height: 40px;
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
		color: var(--rf-primary);
		flex-shrink: 0;
	}
	.banner-copy {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		min-width: 0;
	}
	.banner-title {
		margin: 0;
		font-size: var(--rf-size-page);
		line-height: var(--rf-leading-page);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.banner-desc {
		margin: 0;
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
		color: var(--rf-secondary);
	}
	.banner-action {
		flex-shrink: 0;
	}
	.section-block,
	.legacy-panel {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
	}
	.legacy-panel {
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.legacy-head {
		display: flex;
		flex-wrap: wrap;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--rf-space-4);
	}
	.section-heading {
		margin: 0;
		font-size: var(--rf-size-subheading);
		line-height: var(--rf-leading-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.subsection-heading {
		margin: 0;
		font-size: var(--rf-size-body);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.legacy-summary {
		margin: var(--rf-space-2) 0 0;
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
		color: var(--rf-secondary);
	}
	.legacy-actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-2);
	}
	.draft-list {
		list-style: none;
		margin: 0;
		padding: 0 var(--rf-space-5);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.draft-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-3);
		padding: var(--rf-space-4) 0;
		font-size: var(--rf-size-secondary);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.draft-row:first-child {
		border-top: 0;
	}
	.draft-name {
		overflow-wrap: anywhere;
	}
	.draft-link {
		color: var(--rf-text);
		text-decoration: underline;
	}
	.import-box {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
		padding: var(--rf-space-5);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface);
	}
	.import-label {
		display: grid;
		gap: var(--rf-space-2);
		font-size: var(--rf-size-secondary);
	}
	.upload-preview {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		padding-inline-start: var(--rf-space-4);
		border-inline-start: 2px solid var(--rf-line-strong);
		font-size: var(--rf-size-secondary);
	}
	.upload-title {
		margin: 0;
		font-weight: var(--rf-weight-medium);
	}
	.upload-meta {
		margin: 0;
		color: var(--rf-secondary);
	}
	.versions-list {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
	}
</style>
