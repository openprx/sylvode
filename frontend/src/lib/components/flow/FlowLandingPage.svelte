<svelte:options runes />

<script lang="ts">
	import { getContext, onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import { FileText, Plus } from '@lucide/svelte';
	import type { FlowObjectView } from '#lib/api/flow.js';
	import { FlowCommandService, flowErrorFromResult } from '#lib/flow/command-service.js';
	import { FLOW_NAV_VIEW_CONTEXT, FLOW_SCOPE_CONTEXT } from '#lib/flow/context-keys.js';
	import { flowErrorDetailKey } from '#lib/flow/errors.js';
	import type { FlowError } from '#lib/flow/types.js';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import FlowObjectIcon from './FlowObjectIcon.svelte';

	const flowScopeId = getContext<() => string>(FLOW_SCOPE_CONTEXT);
	const navView = getContext<{ refresh: () => Promise<void> } | undefined>(FLOW_NAV_VIEW_CONTEXT);
	const commandService = new FlowCommandService();

	const workspaceId = $derived((page.params as { workspaceId?: string }).workspaceId ?? null);

	let loading = $state(true);
	let creating = $state(false);
	let errorKey = $state<string | null>(null);
	let recentPages = $state<FlowObjectView[]>([]);

	function objectHref(objectId: string): string {
		return workspaceId
			? resolve('/(app)/workspace/[workspaceId]/flow/[objectId]', { workspaceId, objectId })
			: resolve('/(app)/flow/[objectId]', { objectId });
	}

	async function loadLanding() {
		loading = true;
		errorKey = null;
		let redirected = false;
		let scopeId: string;
		try {
			scopeId = flowScopeId();
		} catch {
			loading = false;
			return;
		}
		try {
			const pageRes = await commandService.listObjects(scopeId, {
				limit: 100,
				object_type: 'page'
			});
			if (pageRes.code === 0 && pageRes.data) {
				const pages = pageRes.data.items
					.filter((item) => item.scope_id === scopeId && item.object_type === 'page')
					.sort((a, b) => b.updated_at.localeCompare(a.updated_at));
				if (pages.length > 0) {
					recentPages = pages.slice(0, 6);
					redirected = true;
					// eslint-disable-next-line svelte/no-navigation-without-resolve -- objectHref calls resolve(...)
					await goto(objectHref(pages[0].id), { replaceState: true });
					return;
				}
			} else if (pageRes.code !== 0) {
				errorKey = flowErrorDetailKey(flowErrorFromResult(pageRes));
			}
		} catch (error) {
			errorKey = flowErrorDetailKey(error as FlowError);
		} finally {
			if (!redirected) loading = false;
		}
	}

	async function createFirstPage() {
		if (creating) return;
		creating = true;
		errorKey = null;
		try {
			const scopeId = flowScopeId();
			const created = await commandService.createObject(scopeId, {
				object_type: 'page',
				title: get(t)('flow.nav.untitled')
			});
			await navView?.refresh();
			// eslint-disable-next-line svelte/no-navigation-without-resolve -- objectHref calls resolve(...)
			await goto(objectHref(created.object.id));
		} catch (error) {
			errorKey = flowErrorDetailKey(error as FlowError);
		} finally {
			creating = false;
		}
	}

	onMount(() => {
		void loadLanding();
	});
</script>

<div class="flex flex-1 items-center justify-center p-8">
	{#if loading}
		<div class="w-full max-w-md space-y-3" role="status" aria-label={$t('common.loading')}>
			<Skeleton width="50%" height="24px" />
			<Skeleton width="100%" height="16px" />
			<Skeleton width="75%" height="16px" />
		</div>
	{:else if recentPages.length > 0}
		<div class="w-full max-w-lg rounded-card border border-line bg-raised p-6">
			<div class="mb-4 flex items-center justify-between gap-3">
				<h1 class="text-subhead font-semibold text-fg">{$t('uxWork.flow.recentPages')}</h1>
				<button
					type="button"
					disabled={creating}
					onclick={createFirstPage}
					class="inline-flex min-h-10 items-center gap-1.5 rounded-control rf-filled bg-primary px-3 text-label font-medium text-on-primary disabled:opacity-60"
				>
					<Plus class="h-4 w-4" aria-hidden={true} />
					{$t('uxWork.flow.createFirstPage')}
				</button>
			</div>
			<ul class="space-y-1">
				{#each recentPages as item (item.id)}
					<li>
						<a
							href={workspaceId
								? resolve('/(app)/workspace/[workspaceId]/flow/[objectId]', {
										workspaceId,
										objectId: item.id
									})
								: resolve('/(app)/flow/[objectId]', { objectId: item.id })}
							class="flex items-center gap-2 rounded-control px-3 py-2 text-support text-fg hover:bg-surface"
						>
							<FlowObjectIcon appearance={item.appearance} objectId={item.id} />
							<span class="truncate">{item.title || $t('flow.nav.untitled')}</span>
						</a>
					</li>
				{/each}
			</ul>
		</div>
	{:else}
		<div class="w-full max-w-md rounded-card border border-line bg-raised p-8 text-center">
			<div
				class="mx-auto mb-4 flex h-12 w-12 items-center justify-center rounded-full bg-surface text-fg-muted"
			>
				<FileText class="h-6 w-6" aria-hidden={true} />
			</div>
			<h1 class="text-subhead font-semibold text-fg">
				{$t('uxWork.flow.landingTitle')}
			</h1>
			<p class="mt-1.5 text-support text-fg-muted">
				{$t('uxWork.flow.landingDescription')}
			</p>
			{#if errorKey}
				<p class="mt-3 text-meta text-danger" role="alert">{$t(errorKey)}</p>
			{/if}
			<div class="mt-5 flex justify-center">
				<button
					type="button"
					disabled={creating}
					onclick={createFirstPage}
					data-testid="flow-landing-create"
					class="inline-flex min-h-11 items-center gap-1.5 rounded-control rf-filled bg-primary px-4 text-label font-medium text-on-primary disabled:opacity-60"
				>
					<Plus class="h-4 w-4" aria-hidden={true} />
					{$t('uxWork.flow.createFirstPage')}
				</button>
			</div>
		</div>
	{/if}
</div>
