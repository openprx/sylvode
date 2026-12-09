<script lang="ts">
	// Relations panel (`ui-surface-v1.md` "后续版本 UI 派生" v0.5). Rows, paging, filtering and the
	// fail-closed integrity rule live in `FlowRelationsController` (`lib/flow/relations-panel.ts`).
	// An unavailable row renders placeholder copy only: no link and no copy action.
	import { untrack } from 'svelte';
	import { t } from 'svelte-i18n';
	import { page } from '$app/state';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import { flowObjectHref } from '#lib/flow/href.js';
	import {
		FlowRelationsController,
		RELATION_DIRECTIONS,
		RELATION_DIRECTION_KEYS,
		relationTarget,
		type RelationsSnapshot
	} from '#lib/flow/relations-panel.js';
	import type { FlowRelationDirection } from '#lib/api/flow.js';

	const RELATION_TYPE_KEYS: Readonly<Record<string, string>> = {
		embeds: 'uxWork.flow.relationTypes.embeds',
		references: 'uxWork.flow.relationTypes.references',
		depends_on: 'uxWork.flow.relationTypes.depends_on',
		blocks: 'uxWork.flow.relationTypes.blocks',
		child_page: 'uxWork.flow.relationTypes.child_page',
		linked_work_item: 'uxWork.flow.relationTypes.linked_work_item',
		relates_to: 'uxWork.flow.relationTypes.relates_to',
		sop_doc: 'uxWork.flow.relationTypes.sop_doc',
		escalates_to: 'uxWork.flow.relationTypes.escalates_to',
		governed_by: 'uxWork.flow.relationTypes.governed_by',
		featured_on: 'uxWork.flow.relationTypes.featured_on',
		parent_of: 'uxWork.flow.relationTypes.parent_of',
		mentions: 'uxWork.flow.relationTypes.mentions'
	};

	interface Props {
		objectId: string;
		scopeId: string;
		workspaceId?: string | null;
		active?: boolean;
	}

	let { objectId, scopeId, workspaceId = null, active = true }: Props = $props();

	let snapshot = $state<RelationsSnapshot | null>(null);
	let controller: FlowRelationsController | null = null;
	let wasActive = $state(false);
	let initializedFor = '';

	const effectiveWorkspaceId = $derived(
		workspaceId ?? (page.params as { workspaceId?: string }).workspaceId ?? null
	);

	function relationTypeLabel(slug: string): string {
		const key = RELATION_TYPE_KEYS[slug];
		if (key) return $t(key);
		return slug.replace(/[_-]+/g, ' ');
	}

	$effect(() => {
		const oid = objectId;
		const sid = scopeId;
		const next = new FlowRelationsController(oid, sid, (value) => (snapshot = value));
		controller = next;
		initializedFor = `${oid}:${sid}`;
		wasActive = untrack(() => active);
		void next.load();
		return () => {
			if (controller === next) controller = null;
		};
	});

	$effect(() => {
		const isActive = active;
		const key = `${objectId}:${scopeId}`;
		if (isActive && !wasActive && initializedFor === key && controller) {
			untrack(() => {
				void controller?.reload();
			});
		}
		wasActive = isActive;
	});

	function setDirection(event: Event): void {
		if (!controller || !snapshot) return;
		const direction = (event.currentTarget as HTMLSelectElement).value as FlowRelationDirection;
		void controller.setFilter({ ...snapshot.filter, direction });
	}

	function setType(event: Event): void {
		if (!controller || !snapshot) return;
		const relationType = (event.currentTarget as HTMLSelectElement).value;
		void controller.setFilter({ ...snapshot.filter, relationType });
	}

	const selectClass =
		'min-h-11 w-full rounded-control border border-input bg-field px-2 text-support text-fg';
	const linkButtonClass =
		'min-h-11 rounded-control px-2 text-meta font-medium text-fg underline disabled:text-fg-muted disabled:hover:bg-transparent';
</script>

<div class="space-y-3 text-support" data-testid="flow-relations-panel">
	{#if snapshot}
		<div class="flex items-end gap-2">
			<div class="grid flex-1 grid-cols-2 gap-2">
				<label class="block">
					<span class="mb-1 block text-meta text-fg-muted"
						>{$t('flow.relations.direction.label')}</span
					>
					<select
						aria-label={$t('flow.relations.direction.label')}
						class={selectClass}
						value={snapshot.filter.direction}
						onchange={setDirection}
					>
						{#each RELATION_DIRECTIONS as direction (direction)}
							<option value={direction}>{$t(RELATION_DIRECTION_KEYS[direction])}</option>
						{/each}
					</select>
				</label>
				<label class="block">
					<span class="mb-1 block text-meta text-fg-muted">{$t('flow.relations.type.label')}</span>
					<select
						aria-label={$t('flow.relations.type.label')}
						class={selectClass}
						value={snapshot.filter.relationType}
						onchange={setType}
					>
						<option value="">{$t('flow.relations.type.all')}</option>
						{#each snapshot.relationTypes as relationType (relationType)}
							<option value={relationType}>{relationTypeLabel(relationType)}</option>
						{/each}
					</select>
				</label>
			</div>
			<button
				type="button"
				class="inline-flex min-h-11 min-w-11 shrink-0 items-center justify-center rounded-control border border-input bg-field text-fg-muted hover:bg-surface hover:text-fg disabled:opacity-50"
				aria-label={$t('uxWork.flow.relationsRefresh')}
				title={$t('uxWork.flow.relationsRefresh')}
				disabled={snapshot.loading}
				data-testid="flow-relations-refresh"
				onclick={() => void controller?.reload()}
			>
				<RefreshCw class={`size-4 ${snapshot.loading ? 'animate-spin' : ''}`} aria-hidden="true" />
			</button>
		</div>

		<div aria-live="polite">
			{#if snapshot.failureKey}
				<p class="text-danger" role="alert" data-testid="flow-relations-error">
					{$t(snapshot.failureKey)}
				</p>
				<button type="button" class={linkButtonClass} onclick={() => controller?.reload()}>
					{$t('flow.relations.retry')}
				</button>
			{:else if snapshot.loading && snapshot.rows.length === 0}
				<p class="text-fg-muted">{$t('flow.relations.loading')}</p>
			{:else if snapshot.loaded && snapshot.rows.length === 0}
				<p class="text-fg-muted">{$t('flow.relations.empty')}</p>
			{/if}
		</div>

		{#if !snapshot.failureKey && snapshot.rows.length > 0}
			<ul class="space-y-2" data-testid="flow-relations-list">
				{#each snapshot.rows as row, index (index)}
					{@const target = relationTarget(row)}
					{#if row.kind === 'visible' && target}
						<li class="border-l-2 border-line pl-3" data-testid="flow-relation-row">
							<p class="text-meta text-fg-muted">
								{row.direction === 'outgoing'
									? $t('flow.relations.row.outgoing')
									: $t('flow.relations.row.incoming')}
								· {relationTypeLabel(row.relationType)}
							</p>
							<!-- eslint-disable svelte/no-navigation-without-resolve -- flowObjectHref calls resolve(...) -->
							<a
								href={flowObjectHref(target, effectiveWorkspaceId)}
								class="inline-flex min-h-11 items-center font-medium text-fg underline"
							>
								{row.title || $t('flow.nav.untitled')}
							</a>
							<!-- eslint-enable svelte/no-navigation-without-resolve -->
						</li>
					{:else}
						<li
							class="border-l-2 border-dashed border-line pl-3 text-fg-muted"
							data-testid="flow-relation-unavailable"
						>
							{$t('flow.relations.unavailable')}
						</li>
					{/if}
				{/each}
			</ul>
			{#if snapshot.hasMore}
				<button
					type="button"
					class={linkButtonClass}
					disabled={snapshot.loading}
					onclick={() => controller?.loadMore()}
				>
					{$t('flow.relations.loadMore')}
				</button>
			{/if}
		{/if}
	{/if}
</div>
