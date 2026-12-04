<svelte:options runes />

<script lang="ts">
	import { randomUuid } from '#lib/utils/uuid.js';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { onMount } from 'svelte';
	import { locale, t } from 'svelte-i18n';
	import ArrowUpRight from '@lucide/svelte/icons/arrow-up-right';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import ChevronUp from '@lucide/svelte/icons/chevron-up';
	import Puzzle from '@lucide/svelte/icons/puzzle';
	import Upload from '@lucide/svelte/icons/upload';
	import EventRules from '#lib/notifications/plugin-events/EventRules.svelte';
	import { readPluginUpload } from '#lib/plugins/upload.js';
	import PluginPlacementFields from '#lib/components/plugins/PluginPlacementFields.svelte';
	import { validPlacementPositions } from '#lib/plugins/record-entries.js';
	import {
		grantOptionsV3,
		slotLabelKey,
		grantsValidV3,
		installedLayoutDraftV3,
		normalizeGrantsV3,
		toggleGrantV3,
		type GrantOptionV3
	} from '#lib/plugins/layout-v3.js';
	import ProjectPluginRequests from '#lib/components/plugins/ProjectPluginRequests.svelte';
	import PluginProjectHistory from '#lib/components/plugins/PluginProjectHistory.svelte';
	import ProjectSettingsShell from '#lib/project/settings/ProjectSettingsShell.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { projectsApi } from '#lib/api/projects.js';
	import { apiClient } from '#lib/api/client.js';
	import {
		pluginExtensionsApi,
		pluginLibraryApi,
		pluginPackagesApi,
		type InstalledPluginPackage,
		type PluginBinding,
		type PluginBindingEvent,
		type PluginGrant,
		type PluginPlacement,
		type PluginUploadV3
	} from '#lib/api/plugin-packages.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';

	const projectId = $derived(requireRouteParam(page.params.projectId, 'projectId'));
	const workspaceId = $derived(requireRouteParam(page.params.workspaceId, 'workspaceId'));
	let packages = $state<InstalledPluginPackage[]>([]);
	let bindings = $state<PluginBinding[]>([]);
	let history = $state<PluginBindingEvent[] | undefined>();
	let candidate = $state<PluginUploadV3 | null>(null);
	let installOpen = $state(false);
	let loading = $state(true);
	let allowed = $state(false);
	let busy = $state(false);
	let removing = $state<string | null>(null);
	let error = $state('');
	let backendMessage = $state('');
	let notice = $state('');
	let selected = $state<InstalledPluginPackage | null>(null);
	let grants = $state<PluginGrant[]>([]);
	let extensionSupported = $state(false);
	let resetting = $state<string | null>(null);
	let placements = $state<PluginPlacement[] | undefined>();
	const validPositions = $derived(validPlacementPositions(placements));
	const selectedManifest = $derived(selected?.manifest ?? null);
	const grantsReady = $derived(selectedManifest ? grantsValidV3(selectedManifest, grants) : false);
	const candidateBlocked = $derived(!!candidate && !extensionSupported);
	let fileInput: HTMLInputElement | undefined = $state();
	let priorMutation: { signature: string; requestId: string } | undefined;
	let fileRead = 0;
	let scope = 0;

	$effect(() => {
		const id = projectId;
		const workspace = workspaceId;
		const mine = ++scope;
		allowed = false;
		loading = true;
		packages = [];
		bindings = [];
		history = undefined;
		extensionSupported = false;
		resetting = null;
		candidate = null;
		installOpen = false;
		selected = null;
		removing = null;
		error = '';
		backendMessage = '';
		notice = '';
		busy = false;
		void load(workspace, id, mine);
	});

	onMount(() => {
		const signal = apiClient.authSessionSignal();
		const onAbort = () => {
			scope++;
			allowed = false;
			candidate = null;
			selected = null;
			loading = false;
			error = 'plugins.sessionChanged';
		};
		signal.addEventListener('abort', onAbort, { once: true });
		return () => {
			scope++;
			signal.removeEventListener('abort', onAbort);
		};
	});

	async function load(workspace: string, project: string, mine: number, preserveError = false) {
		const [metadata, response] = await Promise.all([
			projectsApi.get(project),
			pluginPackagesApi.list(project)
		]);
		if (scope !== mine) return;
		loading = false;
		allowed = metadata.data?.workspace_id === workspace && response.code === 0 && !!response.data;
		if (!response.data || !allowed) {
			error =
				response.error_code === 'feature_disabled'
					? 'plugins.featureDisabled'
					: response.code === 403
						? 'plugins.manageDenied'
						: 'plugins.manageUnavailable';
			return;
		}
		packages = response.data.items;
		bindings = response.data.bindings;
		history = response.data.binding_history;
		extensionSupported = response.data.extension_supported === true;
		if (!preserveError) error = '';
	}

	async function chooseFile(event: Event) {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		const mine = scope;
		const read = ++fileRead;
		candidate = null;
		notice = backendMessage = error = '';
		if (!file) return;
		try {
			const value = await readPluginUpload(file);
			if (mine === scope && read === fileRead) candidate = value;
		} catch {
			if (mine === scope && read === fileRead) error = 'plugins.badPackage';
		}
	}

	async function install() {
		if (!candidate || busy) return;
		const mine = scope;
		const id = projectId;
		busy = true;
		error = backendMessage = notice = '';
		const response = await pluginPackagesApi.install(id, candidate);
		if (mine !== scope) return;
		busy = false;
		if (response.code !== 0 || !response.data) {
			error = 'plugins.installFailed';
			backendMessage = response.message;
			return;
		}
		candidate = null;
		installOpen = false;
		if (fileInput) fileInput.value = '';
		notice = 'plugins.installed';
		await load(workspaceId, id, mine);
	}

	function review(item: InstalledPluginPackage) {
		if (selected?.id === item.id) {
			selected = null;
			priorMutation = undefined;
			return;
		}
		selected = item;
		const active = bindings.find((binding) => binding.key === item.manifest.key);
		grants = active?.package_id === item.id ? [...active.grants] : [];
		placements = installedLayoutDraftV3(item, active);
		grants = normalizeGrantsV3(item.manifest, grants);
		priorMutation = undefined;
		error = backendMessage = notice = '';
	}

	function toggleGrant(grant: PluginGrant, enabled: boolean) {
		if (selectedManifest) grants = toggleGrantV3(selectedManifest, grants, grant, enabled);
		priorMutation = undefined;
	}

	function editPlacement(
		id: string,
		change: Partial<Pick<PluginPlacement, 'enabled' | 'position'>>
	) {
		placements = placements?.map((placement) =>
			placement.id === id ? { ...placement, ...change } : placement
		);
		priorMutation = undefined;
	}

	async function updateBinding(key: string, item: InstalledPluginPackage | null) {
		if (busy || (item && (!grantsReady || !validPositions))) return;
		const id = projectId;
		const mine = scope;
		const active = bindings.find((binding) => binding.key === key);
		busy = true;
		error = backendMessage = notice = '';
		const change = {
			package_id: item?.id ?? null,
			expected_generation: active?.generation ?? 0,
			grants: item ? $state.snapshot(grants).sort() : [],
			...(item && placements ? { placements: $state.snapshot(placements) } : {})
		};
		const signature = JSON.stringify([key, change]);
		if (priorMutation?.signature !== signature)
			priorMutation = { signature, requestId: randomUuid() };
		const response = await pluginPackagesApi.setBinding(id, key, {
			...change,
			request_id: priorMutation.requestId
		});
		if (mine !== scope) return;
		busy = false;
		if (response.code !== 0) {
			error = response.code === 409 ? 'plugins.bindingChanged' : 'plugins.bindingFailed';
			backendMessage = response.message;
			if (response.code === 409) {
				selected = null;
				priorMutation = undefined;
				await load(workspaceId, id, mine, true);
			}
			return;
		}
		selected = null;
		priorMutation = undefined;
		notice = item ? 'plugins.bindingSaved' : 'plugins.disabled';
		await load(workspaceId, id, mine);
	}

	async function resetConfiguration(item: InstalledPluginPackage) {
		const key = item.manifest.key;
		const active = bindings.find((binding) => binding.key === key);
		if (busy || resetting !== key || !active || active.package_id !== null) return;
		const id = projectId;
		const mine = scope;
		busy = true;
		error = backendMessage = notice = '';
		const change = { expected_generation: active.generation };
		const signature = JSON.stringify(['reset', key, change]);
		if (priorMutation?.signature !== signature)
			priorMutation = { signature, requestId: randomUuid() };
		const response = await pluginExtensionsApi.resetConfiguration(id, key, {
			...change,
			request_id: priorMutation.requestId
		});
		if (mine !== scope) return;
		busy = false;
		if (response.code !== 0) {
			error = response.code === 409 ? 'plugins.bindingChanged' : 'plugins.layoutV3.resetFailed';
			backendMessage = response.message;
			if (response.code === 409) {
				priorMutation = undefined;
				resetting = null;
				await load(workspaceId, id, mine, true);
			}
			return;
		}
		priorMutation = undefined;
		resetting = null;
		notice = 'plugins.layoutV3.resetDone';
		await load(workspaceId, id, mine);
	}

	async function removeFromProject(item: InstalledPluginPackage) {
		if (!item.library_source_id || removing !== item.id || busy) return;
		const mine = scope;
		const id = projectId;
		const workspace = workspaceId;
		busy = true;
		error = backendMessage = notice = '';
		const response = await pluginLibraryApi.revoke(id, item.library_source_id);
		if (mine !== scope) return;
		if (response.code === 0) {
			selected = removing = null;
			notice = 'plugins.library.removedNotice';
			await load(workspace, id, mine);
		} else error = 'plugins.library.removeFailed';
		busy = false;
	}
</script>

{#snippet grantText(option: GrantOptionV3)}
	{#if option.kind === 'display'}
		{$t('plugins.layoutV3.grant.display')}
	{:else if option.kind === 'events'}
		{$t('pluginEvents.grantEvents', { values: { id: option.grant.slice(7) } })}
	{:else if option.kind === 'notify'}
		{$t('pluginEvents.grantNotify')}
	{:else if option.kind === 'read' && option.read}
		{$t('plugins.layoutV3.grant.read', {
			values: { fields: option.read.fields.join(', '), form: option.read.form_key }
		})}
	{:else}
		{$t(`plugins.capability.${option.grant}`)}
	{/if}
{/snippet}

<ProjectSettingsShell
	title={$t('plugins.projectSettings')}
	description={$t('plugins.projectSettingsLead')}
	testId="project-plugins-section"
>
	{#snippet actions()}
		<a href={resolve('/(app)/plugins')} class="library-link">
			<span>{$t('plugins.library.title')}</span>
			<ArrowUpRight size={14} strokeWidth={1.75} aria-hidden="true" />
		</a>
		{#if allowed && !installOpen}
			<Button variant="primary" onclick={() => (installOpen = true)}>
				{$t('plugins.installPackage')}
			</Button>
		{/if}
	{/snippet}

	{#if error && allowed}
		<TipBar tone="danger">
			{$t(error)}{#if backendMessage}
				· {backendMessage}{/if}
		</TipBar>
	{/if}
	{#if notice}
		<TipBar tone="neutral">{$t(notice)}</TipBar>
	{/if}

	{#if loading}
		<StateBlock kind="loading" thing={$t('plugins.projectSettings')} />
	{:else if !allowed}
		<StateBlock
			kind={error === 'plugins.manageDenied' ? 'forbidden' : 'loadFailed'}
			message={$t(error || 'plugins.manageUnavailable')}
			action={error === 'plugins.manageDenied'
				? undefined
				: { run: () => void load(workspaceId, projectId, scope) }}
		/>
	{:else}
		{#key projectId}
			<ProjectPluginRequests {projectId} onApproved={() => load(workspaceId, projectId, scope)} />
		{/key}

		{#if installOpen || candidate}
			<section class="panel">
				<header class="panel-head">
					<h2 class="panel-title">{$t('plugins.installPackage')}</h2>
					<Button
						variant="text"
						size="sm"
						disabled={busy}
						onclick={() => {
							installOpen = false;
							candidate = null;
							if (fileInput) fileInput.value = '';
						}}
					>
						{$t('common.cancel')}
					</Button>
				</header>

				<label for="plugin-package-file" class="dropzone">
					<Upload size={18} strokeWidth={1.75} aria-hidden="true" />
					<span class="dropzone-label">{$t('plugins.packageFile')}</span>
					<span class="dropzone-hint">{$t('plugins.uploadHint')}</span>
					<input
						id="plugin-package-file"
						type="file"
						bind:this={fileInput}
						accept=".json,application/json"
						disabled={busy}
						onchange={chooseFile}
						class="file-input"
					/>
				</label>

				{#if candidate}
					<div class="preview">
						<div class="preview-head">
							<strong>{candidate.manifest.name}</strong>
							<span class="version-pill">v{candidate.manifest.version}</span>
						</div>
						<p class="meta">
							{$t('plugins.publisher', { values: { publisher: candidate.manifest.publisher } })}
							· {$t(`plugins.layoutV3.profile.${candidate.manifest.profile}`)}
						</p>
						<div class="preview-group">
							<p class="group-label">{$t('plugins.contributedLocations')}</p>
							<ul class="bullet-list">
								{#each candidate.manifest.contributions as contribution (contribution.id)}
									<li>
										{contribution.label} · {$t(slotLabelKey(contribution.slot))}
										{#if contribution.slot !== 'workspace.background'}
											· {contribution.route
												? $t('plugins.layoutV3.route', { values: { route: contribution.route } })
												: $t('plugins.layoutV3.form', {
														values: { form: contribution.form_key }
													})}
										{/if}
									</li>
								{/each}
							</ul>
						</div>
						<div class="preview-group">
							<p class="group-label">{$t('plugins.layoutV3.grantsTitle')}</p>
							<ul class="bullet-list">
								{#each grantOptionsV3(candidate.manifest) as option (option.grant)}
									<li>{@render grantText(option)}</li>
								{/each}
							</ul>
						</div>
						{#if !extensionSupported}
							<TipBar tone="warning">{$t('plugins.layoutV3.extensionsUnavailable')}</TipBar>
						{/if}
						<div class="action-row">
							<Button
								variant="primary"
								onclick={install}
								loading={busy}
								disabled={candidateBlocked}
							>
								{$t('plugins.installPackage')}
							</Button>
							<Button
								variant="secondary"
								disabled={busy}
								onclick={() => {
									candidate = null;
									if (fileInput) fileInput.value = '';
								}}
							>
								{$t('common.cancel')}
							</Button>
						</div>
					</div>
				{/if}
			</section>
		{/if}

		<section class="list-section" aria-labelledby="installed-plugins">
			<div class="list-head">
				<h2 id="installed-plugins" class="section-title">{$t('plugins.installedVersions')}</h2>
				<span class="count-pill">{packages.length}</span>
			</div>

			{#if !packages.length}
				<StateBlock
					kind="empty"
					message={$t('plugins.noPackages')}
					action={{
						label: $t('plugins.installPackage'),
						run: () => (installOpen = true),
						primary: true
					}}
				/>
			{:else}
				<ul class="cards">
					{#each packages as item (item.id)}
						{@const binding = bindings.find((entry) => entry.key === item.manifest.key)}
						{@const active = binding?.package_id === item.id}
						{@const open = selected?.id === item.id}
						<li class="card">
							<div class="card-head">
								<div class="card-identity">
									<span class="icon-badge" aria-hidden="true">
										<Puzzle size={16} strokeWidth={1.75} />
									</span>
									<div class="card-title-block">
										<div class="card-title-line">
											<h3 class="card-title">{item.manifest.name}</h3>
											<span class="version-pill">v{item.manifest.version}</span>
											<StatusChip tone={active ? 'success' : 'neutral'}>
												{active
													? $t('plugins.activeVersion', {
															values: { generation: binding.generation }
														})
													: $t('plugins.inactiveVersion')}
											</StatusChip>
										</div>
										<p class="meta">
											{$t('plugins.publisher', { values: { publisher: item.manifest.publisher } })}
											· {$t(`plugins.layoutV3.profile.${item.manifest.profile}`)}
											{#if item.installed_at}
												· {$t('plugins.installedAt', {
													values: {
														date: new Intl.DateTimeFormat($locale || 'en', {
															dateStyle: 'medium'
														}).format(new Date(item.installed_at))
													}
												})}
											{/if}
										</p>
									</div>
								</div>
								<Button
									variant="secondary"
									size="sm"
									aria-expanded={open}
									disabled={busy}
									onclick={() => review(item)}
								>
									{#if open}
										<ChevronUp size={14} strokeWidth={1.9} aria-hidden="true" />
										{$t('plugins.collapse')}
									{:else}
										<ChevronDown size={14} strokeWidth={1.9} aria-hidden="true" />
										{$t('plugins.configure')}
									{/if}
								</Button>
							</div>

							{#if item.manifest.contributions.length > 0}
								<ul class="contrib-pills">
									{#each item.manifest.contributions as contribution (contribution.id)}
										<li class="contrib-pill">
											{contribution.label} · {$t(slotLabelKey(contribution.slot))}
											{#if contribution.slot !== 'workspace.background'}
												· {contribution.route
													? $t('plugins.layoutV3.route', { values: { route: contribution.route } })
													: $t('plugins.layoutV3.form', {
															values: { form: contribution.form_key }
														})}
											{/if}
										</li>
									{/each}
								</ul>
							{/if}

							{#if active && item.manifest.events?.length}
								<div class="subpanel">
									{#key projectId + item.id + binding.generation}
										<EventRules
											{projectId}
											manifest={item.manifest}
											generation={binding.generation}
											onsaved={() => load(workspaceId, projectId, scope)}
										/>
									{/key}
								</div>
							{/if}

							{#if open}
								<div class="drawer">
									<fieldset class="grants-box">
										<legend class="grants-legend">{$t('plugins.grantAccess')}</legend>
										<p class="meta">{$t('plugins.layoutV3.grantsHelp')}</p>
										{#each grantOptionsV3(item.manifest) as option (option.grant)}
											<label class="grant-row">
												<input
													type="checkbox"
													checked={grants.includes(option.grant)}
													disabled={busy}
													onchange={(event) =>
														toggleGrant(option.grant, event.currentTarget.checked)}
												/>
												<span>{@render grantText(option)}</span>
											</label>
										{/each}
										{#if !grants.includes('ui.display')}
											<p class="warn-text">{$t('plugins.layoutV3.displayRequired')}</p>
										{/if}
									</fieldset>

									{#if placements}
										<PluginPlacementFields
											contributions={item.manifest.contributions}
											{placements}
											disabled={busy}
											onChange={editPlacement}
										/>
									{/if}

									<div class="action-row">
										<Button
											variant="primary"
											disabled={!grantsReady || !validPositions}
											loading={busy}
											onclick={() => updateBinding(item.manifest.key, item)}
										>
											{$t(
												active
													? placements
														? 'plugins.saveGrantsAndLayout'
														: 'plugins.saveGrants'
													: binding?.package_id
														? 'plugins.switchVersion'
														: 'plugins.enableVersion'
											)}
										</Button>
										{#if active}
											<Button
												variant="danger-quiet"
												disabled={busy}
												onclick={() => updateBinding(item.manifest.key, null)}
											>
												{$t('plugins.disablePlugin')}
											</Button>
										{/if}
										<Button
											variant="secondary"
											disabled={busy}
											onclick={() => {
												selected = null;
												priorMutation = undefined;
											}}
										>
											{$t('common.cancel')}
										</Button>
									</div>

									{#if item.library_source_id || (binding && binding.package_id === null && packages.find((entry) => entry.manifest.key === item.manifest.key)?.id === item.id)}
										<div class="danger-strip">
											{#if item.library_source_id}
												{#if removing === item.id}
													<div class="inline-confirm">
														<p class="meta">{$t('plugins.library.removeQuestion')}</p>
														<Button
															variant="danger-quiet"
															size="sm"
															disabled={busy}
															onclick={() => removeFromProject(item)}
														>
															{$t('plugins.library.confirm')}
														</Button>
														<Button
															variant="secondary"
															size="sm"
															disabled={busy}
															onclick={() => (removing = null)}
														>
															{$t('common.cancel')}
														</Button>
													</div>
												{:else}
													<Button
														variant="danger-quiet"
														size="sm"
														disabled={busy}
														onclick={() => (removing = item.id)}
													>
														{$t('plugins.library.remove')}
													</Button>
												{/if}
											{/if}

											{#if binding && binding.package_id === null && packages.find((entry) => entry.manifest.key === item.manifest.key)?.id === item.id}
												{#if resetting === item.manifest.key}
													<div class="inline-confirm">
														<p class="meta">
															{$t('plugins.layoutV3.resetConfirm', {
																values: { key: item.manifest.key }
															})}
														</p>
														<Button
															variant="danger-quiet"
															size="sm"
															loading={busy}
															onclick={() => resetConfiguration(item)}
														>
															{$t('plugins.library.confirm')}
														</Button>
														<Button
															variant="secondary"
															size="sm"
															disabled={busy}
															onclick={() => (resetting = null)}
														>
															{$t('common.cancel')}
														</Button>
													</div>
												{:else}
													<div class="inline-confirm">
														<span class="meta">{$t('plugins.layoutV3.resetHelp')}</span>
														<Button
															variant="secondary"
															size="sm"
															disabled={busy}
															onclick={() => (resetting = item.manifest.key)}
														>
															{$t('plugins.layoutV3.reset')}
														</Button>
													</div>
												{/if}
											{/if}
										</div>
									{/if}
								</div>
							{/if}
						</li>
					{/each}
				</ul>
			{/if}
		</section>

		{#key projectId}
			<PluginProjectHistory {projectId} {packages} {history} />
		{/key}
	{/if}
</ProjectSettingsShell>

<style>
	.library-link {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		height: var(--rf-control-height);
		padding: 0 var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line-strong);
		border-radius: var(--rf-radius-button);
		background: var(--rf-surface-white);
		color: var(--rf-text);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-medium);
		text-decoration: none;
		transition: background-color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.library-link:hover {
		background: var(--rf-hover);
	}
	.panel {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line-strong);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.panel-head {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-4);
	}
	.panel-title {
		margin: 0;
		font-size: var(--rf-size-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.dropzone {
		position: relative;
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: var(--rf-space-3);
		padding: var(--rf-space-8) var(--rf-space-6);
		border: var(--rf-border-width) dashed var(--rf-line-strong);
		border-radius: var(--rf-radius-md);
		background: var(--rf-bg);
		color: var(--rf-secondary);
		text-align: center;
		cursor: pointer;
		transition:
			border-color var(--rf-duration-fast) var(--rf-ease-standard),
			background-color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.dropzone:hover {
		border-color: var(--rf-primary);
		background: var(--rf-hover);
	}
	.dropzone-label {
		font-size: var(--rf-size-button);
		font-weight: var(--rf-weight-medium);
		color: var(--rf-text);
	}
	.dropzone-hint {
		font-size: var(--rf-size-secondary);
		color: var(--rf-secondary);
	}
	.file-input {
		position: absolute;
		inset: 0;
		opacity: 0;
		cursor: pointer;
	}
	.preview {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
		padding: var(--rf-space-5);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
	}
	.preview-head {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
		color: var(--rf-text);
	}
	.preview-group {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.group-label {
		margin: 0;
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.bullet-list {
		margin: 0;
		padding-inline-start: var(--rf-space-6);
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		font-size: var(--rf-size-secondary);
		color: var(--rf-secondary);
	}
	.list-section {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
	}
	.list-head {
		display: flex;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.section-title {
		margin: 0;
		font-size: var(--rf-size-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.count-pill {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		min-width: 24px;
		height: 22px;
		padding: 0 var(--rf-space-3);
		border-radius: var(--rf-radius-full);
		background: var(--rf-surface);
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		font-weight: var(--rf-weight-medium);
	}
	.cards {
		list-style: none;
		margin: 0;
		padding: 0;
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
	}
	.card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.card-head {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--rf-space-4);
		flex-wrap: wrap;
	}
	.card-identity {
		display: flex;
		align-items: flex-start;
		gap: var(--rf-space-4);
		min-width: 0;
		flex: 1 1 280px;
	}
	.icon-badge {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 36px;
		height: 36px;
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
		color: var(--rf-primary);
		flex-shrink: 0;
		margin-top: 2px;
	}
	.card-title-block {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		min-width: 0;
	}
	.card-title-line {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.card-title {
		margin: 0;
		font-size: var(--rf-size-subheading);
		line-height: var(--rf-leading-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.version-pill {
		font-family: var(--rf-font-mono-stack);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		color: var(--rf-secondary);
		background: var(--rf-surface);
		padding: var(--rf-space-1) var(--rf-space-3);
		border-radius: var(--rf-radius-xs);
	}
	.meta {
		margin: 0;
		font-size: var(--rf-size-secondary);
		color: var(--rf-secondary);
		line-height: var(--rf-leading-secondary);
	}
	.contrib-pills {
		list-style: none;
		margin: 0;
		padding: var(--rf-space-4) 0 0;
		border-top: var(--rf-border-width) solid var(--rf-line);
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-2);
	}
	.contrib-pill {
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		color: var(--rf-secondary);
		background: var(--rf-surface);
		padding: var(--rf-space-2) var(--rf-space-3);
		border-radius: var(--rf-radius-chip);
	}
	.subpanel {
		padding-top: var(--rf-space-3);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.drawer {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
		padding-top: var(--rf-space-4);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.grants-box {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
		margin: 0;
		padding: var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-bg);
	}
	.grants-legend {
		padding: 0 var(--rf-space-2);
		font-size: var(--rf-size-secondary);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.grant-row {
		display: flex;
		align-items: flex-start;
		gap: var(--rf-space-3);
		font-size: var(--rf-size-secondary);
		color: var(--rf-text);
	}
	.grant-row input {
		margin-top: 3px;
	}
	.warn-text {
		margin: 0;
		font-size: var(--rf-size-meta);
		color: var(--rf-warning);
	}
	.action-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.danger-strip {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
		padding-top: var(--rf-space-3);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.inline-confirm {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
</style>
