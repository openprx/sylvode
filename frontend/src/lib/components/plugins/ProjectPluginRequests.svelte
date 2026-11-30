<svelte:options runes />

<script lang="ts">
	import { onMount } from 'svelte';
	import { t } from 'svelte-i18n';
	import { apiClient } from '#lib/api/client.js';
	import { pluginLibraryApi, type ProjectPluginRequest } from '#lib/api/plugin-packages.js';
	import { grantOptionsV3, slotLabelKey } from '#lib/plugins/layout-v3.js';
	import Button from '#lib/ui/button/Button.svelte';

	let { projectId, onApproved }: { projectId: string; onApproved: () => Promise<void> } = $props();
	let requests = $state<ProjectPluginRequest[]>([]);
	let offered = $state(false);
	let failed = $state(false);
	let selected = $state<ProjectPluginRequest | null>(null);
	let busy = $state(false);
	let error = $state('');
	let notice = $state('');
	let current = true;

	onMount(() => {
		const signal = apiClient.authSessionSignal();
		const abort = () => {
			current = false;
			requests = [];
			selected = null;
			offered = false;
			failed = false;
		};
		signal.addEventListener('abort', abort, { once: true });
		void load();
		return () => {
			abort();
			signal.removeEventListener('abort', abort);
		};
	});

	async function load() {
		if (!current) return;
		const result = await pluginLibraryApi.requests(projectId);
		if (!current) return;
		offered = result.code === 0 && !!result.data;
		failed = !offered && result.code !== 404 && result.code !== 403;
		if (offered && result.data) requests = result.data.items;
	}

	async function review(approve: boolean) {
		if (!selected || busy || !current) return;
		busy = true;
		error = notice = '';
		const result = await pluginLibraryApi.review(projectId, selected.source_id, approve);
		if (!current) return;
		if (result.code === 0) {
			selected = null;
			notice = approve ? 'plugins.library.approvedNotice' : 'plugins.library.rejectedNotice';
			await Promise.all([load(), approve ? onApproved() : Promise.resolve()]);
		} else {
			error = 'plugins.library.reviewFailed';
			if (result.code === 409 || result.code === 404) {
				selected = null;
				await load();
			}
		}
		busy = false;
	}
</script>

{#if offered || failed}
	<section
		aria-labelledby="plugin-library-requests"
		class="space-y-3 rounded-card border border-line bg-raised p-4"
	>
		<h2 id="plugin-library-requests" class="font-semibold">{$t('plugins.library.requests')}</h2>
		{#if failed}
			<p role="alert" class="text-support text-danger">
				{$t('plugins.library.requestsFailed')}
			</p>
			<Button variant="secondary" onclick={load}>{$t('plugins.library.retry')}</Button>
		{:else if !requests.length}
			<p class="text-support text-fg-muted">{$t('plugins.library.noRequests')}</p>
		{/if}
		{#if requests.length}
			<ul class="divide-y divide-line">
				{#each requests as item (item.source_id)}
					{@const manifest = item.manifest}
					<li class="space-y-2 py-3">
						<div class="flex flex-wrap items-center justify-between gap-2">
							<div>
								<h3 class="font-medium">{item.manifest.name} · v{item.manifest.version}</h3>
								<p class="text-support">{item.manifest.key} · {item.manifest.publisher}</p>
							</div>
							<Button
								variant="secondary"
								size="sm"
								disabled={busy}
								onclick={() => {
									selected = item;
									error = notice = '';
								}}
							>
								{$t('plugins.library.reviewRequest')}
							</Button>
						</div>
						{#if selected?.source_id === item.source_id}
							<div class="space-y-3 border-l-2 border-line-strong pl-3 text-support">
								<p>{$t('plugins.library.submittedBy', { values: { owner: item.owner_id } })}</p>
								<p class="break-all font-mono text-meta">SHA-256 {item.package_sha256}</p>
								<p>{$t(`plugins.layoutV3.profile.${manifest.profile}`)}</p>
								<h4 class="font-medium">{$t('plugins.contributedLocations')}</h4>
								<ul class="list-disc pl-5">
									{#each manifest.contributions as contribution (contribution.id)}
										<li>
											{contribution.label} · {$t(
												slotLabelKey(contribution.slot)
											)}{#if contribution.slot !== 'workspace.background'}
												·
												{contribution.route
													? $t('plugins.layoutV3.route', { values: { route: contribution.route } })
													: $t('plugins.layoutV3.form', {
															values: { form: contribution.form_key }
														})}{/if}
										</li>
									{/each}
								</ul>
								<h4 class="font-medium">{$t('plugins.layoutV3.grantsTitle')}</h4>
								<ul class="list-disc pl-5">
									{#each grantOptionsV3(manifest) as option (option.grant)}
										<li>
											{#if option.kind === 'display'}
												{$t('plugins.layoutV3.grant.display')}
											{:else if option.kind === 'events'}{$t('pluginEvents.grantEvents', {
													values: { id: option.grant.slice(7) }
												})}
											{:else if option.kind === 'notify'}{$t('pluginEvents.grantNotify')}
											{:else if option.kind === 'read' && option.read}
												{$t('plugins.layoutV3.grant.read', {
													values: {
														fields: option.read.fields.join(', '),
														form: option.read.form_key
													}
												})}
											{:else}
												{$t(`plugins.capability.${option.grant}`)}
											{/if}
										</li>
									{/each}
								</ul>
								<p>{$t('plugins.library.approvalHelp')}</p>
								<div class="flex flex-wrap gap-2">
									<Button variant="primary" disabled={busy} onclick={() => review(true)}
										>{$t('plugins.library.approve')}</Button
									>
									<Button variant="danger-quiet" disabled={busy} onclick={() => review(false)}
										>{$t('plugins.library.reject')}</Button
									>
									<Button
										variant="secondary"
										disabled={busy}
										onclick={() => {
											selected = null;
										}}>{$t('common.cancel')}</Button
									>
								</div>
							</div>
						{/if}
					</li>
				{/each}
			</ul>
		{/if}
		{#if error}<p role="alert" class="text-support text-danger">{$t(error)}</p>{/if}
		{#if notice}<p role="status" class="text-support">{$t(notice)}</p>{/if}
	</section>
{/if}
