<script lang="ts">
	import { t } from 'svelte-i18n';
	import { page } from '$app/state';
	import FileText from '@lucide/svelte/icons/file-text';
	import { flowApi } from '#lib/api/flow.js';
	import { flowObjectHref } from '#lib/flow/href.js';
	let {
		childId,
		workspaceId = null,
		pendingTitle = null,
		publicView = false
	}: {
		childId: string;
		workspaceId?: string | null;
		pendingTitle?: string | null;
		publicView?: boolean;
	} = $props();
	let title = $state<string | null>(null),
		childState = $state<'loading' | 'pending' | 'ready' | 'unavailable'>('loading');
	const effectiveWorkspaceId = $derived(
		workspaceId ?? (page.params as { workspaceId?: string }).workspaceId ?? null
	);
	$effect(() => {
		const request = new AbortController();
		const id = childId,
			pending = pendingTitle;
		title = null;
		let active = true;
		if (publicView) {
			childState = 'unavailable';
			return;
		}
		childState = pending ? 'pending' : 'loading';
		if (pending) {
			return () => {
				active = false;
				request.abort();
			};
		}
		void flowApi.getObject(id, {}, request.signal).then((result) => {
			if (!active) return;
			if (result.code === 0 && result.data?.object_type === 'page') {
				title = result.data.title;
				childState = 'ready';
			} else childState = pending ? 'pending' : 'unavailable';
		});
		return () => {
			active = false;
			request.abort();
		};
	});
</script>

<div
	class="my-2 rounded-card border border-line px-3 py-2"
	data-testid="flow-body-child-page"
	data-child-id={publicView ? undefined : childId}
	data-state={publicView ? 'restricted' : childState}
>
	{#if publicView}
		<p class="flex items-center gap-2 text-support text-fg-muted">
			<FileText class="size-4 shrink-0 text-fg-muted" aria-hidden="true" />
			<span>{$t('flow.body.privatePageLink')}</span>
		</p>
	{:else if childState === 'ready'}
		<!-- eslint-disable svelte/no-navigation-without-resolve -- flowObjectHref calls resolve(...) -->
		<a
			href={flowObjectHref(childId, effectiveWorkspaceId)}
			class="inline-flex items-center gap-2 text-support text-fg underline"
			draggable="false"
		>
			<FileText class="size-4 shrink-0 text-fg-muted" aria-hidden="true" />
			<span>{title || $t('flow.nav.untitled')}</span>
		</a>
		<!-- eslint-enable svelte/no-navigation-without-resolve -->
	{:else if childState === 'loading'}
		<p role="status" class="flex items-center gap-2 text-support text-fg-muted">
			<FileText class="size-4 shrink-0 text-fg-muted" aria-hidden="true" />
			<span>{$t('common.loading')}</span>
		</p>
	{:else if childState === 'pending'}
		<p role="status" class="flex items-center gap-2 text-support text-fg-muted">
			<FileText class="size-4 shrink-0 text-fg-muted" aria-hidden="true" />
			<span>{pendingTitle || $t('flow.nav.untitled')} · {$t('flow.body.creatingPage')}</span>
		</p>
	{:else}
		<p role="status" class="flex items-center gap-2 text-support text-fg-muted">
			<FileText class="size-4 shrink-0 text-fg-muted" aria-hidden="true" />
			<span>{$t('flow.body.pageUnavailable')}</span>
		</p>
	{/if}
</div>
