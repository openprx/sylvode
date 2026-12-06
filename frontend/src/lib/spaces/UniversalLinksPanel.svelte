<svelte:options runes />

<script lang="ts">
	import { onDestroy, untrack } from 'svelte';
	import { t } from 'svelte-i18n';
	import ArrowDownLeft from '@lucide/svelte/icons/arrow-down-left';
	import ArrowUpRight from '@lucide/svelte/icons/arrow-up-right';
	import Check from '@lucide/svelte/icons/check';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import Link2 from '@lucide/svelte/icons/link-2';
	import Plus from '@lucide/svelte/icons/plus';
	import Unlink from '@lucide/svelte/icons/unlink';
	import Button from '#lib/ui/button/Button.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import { flowApi } from '#lib/api/flow.js';
	import { formsApi } from '#lib/api/forms.js';
	import { issuesApi } from '#lib/api/issues.js';
	import {
		createLink,
		deleteLink,
		listLinks,
		listSpaces,
		type LinkEntityKind,
		type LinkResponse,
		type SpaceResponse
	} from '#lib/api/spaces.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import { safeLinkUrl } from '#lib/utils/safe-url.js';
	import {
		LINK_RELATION_BY_TYPE,
		linkEntityKindOptions,
		linkRelationOptions,
		resolveLinkEndpointHref
	} from './tree.js';

	interface Props {
		workspaceId: string;
		entityKind: LinkEntityKind;
		entityId: string;
		spaceId?: string | null;
		spaces?: readonly SpaceResponse[];
		compact?: boolean;
		collapsible?: boolean;
		defaultOpen?: boolean;
	}

	interface EntityCandidate {
		id: string;
		title: string;
		subtitle?: string;
		spaceId?: string | null;
	}

	const SPACE_SCOPED_KINDS = new Set<LinkEntityKind>([
		'work_item',
		'form',
		'form_record',
		'site',
		'alert'
	]);
	const PICKABLE_KINDS = new Set<LinkEntityKind>(['flow_page', 'work_item', 'form']);

	let {
		workspaceId,
		entityKind,
		entityId,
		spaceId = null,
		spaces = undefined,
		compact = false,
		collapsible = false,
		defaultOpen = true
	}: Props = $props();

	let links = $state<LinkResponse[]>([]);
	let fetchedSpaces = $state<SpaceResponse[]>([]);
	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let adding = $state(false);
	let submitting = $state(false);
	let removingId = $state<string | null>(null);

	let relationType = $state('relates_to');
	let targetKind = $state<LinkEntityKind>('space');
	let targetId = $state('');
	let targetLabel = $state('');
	let targetSpaceId = $state('');
	let formError = $state<string | null>(null);

	let entityQuery = $state('');
	let entityResults = $state<EntityCandidate[]>([]);
	let entitySearching = $state(false);
	let entitySearched = $state(false);
	let selectedEntityTitle = $state('');
	let showManualId = $state(false);
	let entitySearchTimer: ReturnType<typeof setTimeout> | null = null;
	let entitySearchController: AbortController | null = null;
	let entitySearchToken = 0;

	let loadGen = 0;

	const availableSpaces = $derived(spaces ?? fetchedSpaces);
	const spaceNameById = $derived(new Map(availableSpaces.map((s) => [s.id, s.name])));

	const selectableSpaces = $derived(availableSpaces.filter((s) => !s.is_system_root));
	const selectableTargetSpaces = $derived(
		selectableSpaces.filter((s) => !(entityKind === 'space' && s.id === entityId))
	);
	const needsTargetSpace = $derived(SPACE_SCOPED_KINDS.has(targetKind));
	const supportsEntityPicker = $derived(
		targetKind === 'flow_page' ||
			((targetKind === 'work_item' || targetKind === 'form') && Boolean(targetSpaceId || spaceId))
	);

	const outgoingLinks = $derived(
		links.filter((link) => link.source_kind === entityKind && link.source_id === entityId)
	);
	const incomingLinks = $derived(
		links.filter(
			(link) =>
				link.target_kind === entityKind &&
				link.target_id === entityId &&
				!(link.source_kind === entityKind && link.source_id === entityId)
		)
	);

	function cancelEntitySearch() {
		if (entitySearchTimer) {
			clearTimeout(entitySearchTimer);
			entitySearchTimer = null;
		}
		entitySearchController?.abort();
		entitySearchController = null;
		entitySearchToken += 1;
	}

	onDestroy(cancelEntitySearch);

	$effect(() => {
		const ws = workspaceId;
		const ek = entityKind;
		const eid = entityId;
		if (!ws || !eid) return;
		untrack(() => {
			void loadPanel(ws, ek, eid);
		});
	});

	async function loadPanel(ws: string, ek: LinkEntityKind, eid: string) {
		const gen = ++loadGen;
		loading = true;
		loadError = null;

		const [linksRes, spacesRes] = await Promise.all([
			listLinks(ws, { entity_kind: ek, entity_id: eid }),
			spaces === undefined ? listSpaces(ws) : Promise.resolve(null)
		]);

		if (gen !== loadGen) return;
		loading = false;

		if (linksRes.code !== 0 || !linksRes.data) {
			loadError = describeResult(linksRes);
			links = [];
		} else {
			links = linksRes.data.links;
		}

		if (spacesRes && spacesRes.code === 0 && spacesRes.data) {
			fetchedSpaces = spacesRes.data.spaces;
		}
	}

	function resetEntityPicker(autoLoad = false) {
		cancelEntitySearch();
		entityQuery = '';
		entityResults = [];
		entitySearching = false;
		entitySearched = false;
		selectedEntityTitle = '';
		showManualId = !PICKABLE_KINDS.has(targetKind);
		if (autoLoad && (targetKind === 'work_item' || targetKind === 'form')) {
			const scope = targetSpaceId || spaceId || '';
			if (scope) void runEntitySearch('');
		}
	}

	function defaultScopeSpaceId(): string {
		if (spaceId && selectableSpaces.some((s) => s.id === spaceId)) return spaceId;
		return spaceId ?? selectableSpaces[0]?.id ?? '';
	}

	function openAddForm() {
		formError = null;
		relationType = 'relates_to';
		targetKind = selectableTargetSpaces.length > 0 ? 'space' : 'external';
		targetId = targetKind === 'space' ? (selectableTargetSpaces[0]?.id ?? '') : '';
		targetLabel = '';
		targetSpaceId = defaultScopeSpaceId();
		resetEntityPicker(false);
		adding = true;
	}

	function handleTargetKindChange(event: Event & { currentTarget: HTMLSelectElement }) {
		targetKind = event.currentTarget.value as LinkEntityKind;
		targetId = targetKind === 'space' ? (selectableTargetSpaces[0]?.id ?? '') : '';
		targetLabel = '';
		targetSpaceId = SPACE_SCOPED_KINDS.has(targetKind) ? defaultScopeSpaceId() : '';
		formError = null;
		resetEntityPicker(true);
	}

	function handleTargetSpaceChange(event: Event & { currentTarget: HTMLSelectElement }) {
		targetSpaceId = event.currentTarget.value;
		if (targetKind === 'work_item' || targetKind === 'form') {
			targetId = '';
			targetLabel = '';
			resetEntityPicker(true);
		}
	}

	function scheduleEntitySearch() {
		if (entitySearchTimer) clearTimeout(entitySearchTimer);
		const text = entityQuery.trim();
		if (targetKind === 'flow_page' && !text) {
			cancelEntitySearch();
			entityResults = [];
			entitySearching = false;
			entitySearched = false;
			return;
		}
		entitySearchTimer = setTimeout(() => {
			entitySearchTimer = null;
			void runEntitySearch(text);
		}, 240);
	}

	async function runEntitySearch(text: string) {
		cancelEntitySearch();
		const token = ++entitySearchToken;
		const controller = new AbortController();
		entitySearchController = controller;
		const kind = targetKind;
		const scope = targetSpaceId || spaceId || '';

		if (kind === 'flow_page') {
			if (!text) return;
			entitySearching = true;
			const res = await flowApi.searchObjects(
				workspaceId,
				{ q: text, all_visible: true, object_type: 'page', limit: 20 },
				controller.signal
			);
			if (token !== entitySearchToken || controller.signal.aborted) return;
			entitySearching = false;
			entitySearched = true;
			entityResults =
				res.code === 0 && res.data
					? res.data.items
							.filter((item) => item.object.lifecycle_status === 'active')
							.map((item) => ({
								id: item.object.id,
								title: item.object.title || $t('flow.nav.untitled')
							}))
					: [];
			return;
		}

		if (!scope) {
			entityResults = [];
			entitySearched = false;
			return;
		}

		entitySearching = true;
		if (kind === 'work_item') {
			const res = await issuesApi.list(scope, {
				search: text || undefined,
				per_page: 20
			});
			if (token !== entitySearchToken) return;
			entitySearching = false;
			entitySearched = true;
			entityResults =
				res.code === 0 && res.data
					? res.data.items.map((item) => ({
							id: item.id,
							title: item.title,
							subtitle: item.identifier,
							spaceId: item.project_id || scope
						}))
					: [];
			return;
		}

		if (kind === 'form') {
			const res = await formsApi.list(scope, { per_page: 100 });
			if (token !== entitySearchToken) return;
			entitySearching = false;
			entitySearched = true;
			const lower = text.toLowerCase();
			entityResults =
				res.code === 0 && res.data
					? res.data.items
							.filter(
								(item) =>
									!item.archived_at &&
									(!lower ||
										item.name.toLowerCase().includes(lower) ||
										item.key.toLowerCase().includes(lower))
							)
							.slice(0, 20)
							.map((item) => ({
								id: item.id,
								title: item.name,
								subtitle: item.key,
								spaceId: item.project_id || scope
							}))
					: [];
			return;
		}
		entitySearching = false;
	}

	function selectCandidate(candidate: EntityCandidate) {
		targetId = candidate.id;
		selectedEntityTitle = candidate.title;
		if (!targetLabel.trim()) {
			targetLabel = candidate.title;
		}
		if (candidate.spaceId) {
			targetSpaceId = candidate.spaceId;
		}
		formError = null;
	}

	function normalizeTargetId(kind: LinkEntityKind, raw: string): string {
		const trimmed = raw.trim();
		if (kind !== 'flow_page') return trimmed;
		const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
		if (uuid.test(trimmed)) return trimmed;
		try {
			const url = new URL(
				trimmed,
				typeof window !== 'undefined' ? window.location.origin : 'http://localhost'
			);
			const match = /\/flow\/([0-9a-f-]+)\/?$/i.exec(url.pathname);
			if (match && uuid.test(match[1])) return match[1];
		} catch {
			// Keep raw value when not a valid URL.
		}
		return trimmed;
	}

	async function handleCreateLink(event: SubmitEvent) {
		event.preventDefault();
		if (submitting) return;
		const trimmedTarget = normalizeTargetId(targetKind, targetId);
		if (!trimmedTarget) {
			formError = $t('spaces.links.targetRequired');
			return;
		}

		submitting = true;
		formError = null;

		const labelText =
			targetLabel.trim() ||
			selectedEntityTitle.trim() ||
			(targetKind === 'space' ? (spaceNameById.get(trimmedTarget) ?? '') : '');

		const resolvedTargetSpaceId =
			targetKind === 'space'
				? trimmedTarget
				: SPACE_SCOPED_KINDS.has(targetKind)
					? targetSpaceId.trim() || spaceId || undefined
					: undefined;

		const res = await createLink(workspaceId, {
			source_kind: entityKind,
			source_id: entityId,
			source_space_id: spaceId ?? undefined,
			target_kind: targetKind,
			target_id: trimmedTarget,
			target_space_id: resolvedTargetSpaceId,
			relation_type: relationType,
			metadata: labelText ? { label: labelText } : {}
		});

		submitting = false;
		if (res.code !== 0 || !res.data) {
			formError = describeResult(res);
			return;
		}

		links = [res.data, ...links.filter((item) => item.id !== res.data?.id)];
		adding = false;
		toast.success($t('spaces.links.createdToast'));
	}

	async function handleDeleteLink(linkId: string) {
		if (removingId) return;
		removingId = linkId;
		const res = await deleteLink(workspaceId, linkId);
		removingId = null;

		if (res.code !== 0) {
			toast.error(describeResult(res));
			return;
		}
		links = links.filter((item) => item.id !== linkId);
		toast.success($t('spaces.links.deletedToast'));
	}

	function relationMeta(type: string): {
		label: string;
		tone: 'neutral' | 'success' | 'warning' | 'danger';
	} {
		const known = LINK_RELATION_BY_TYPE.get(type);
		if (known) {
			return { label: $t(known.labelKey), tone: known.tone };
		}
		return { label: type.replace(/[_-]+/g, ' '), tone: 'neutral' };
	}

	function endpointDisplayLabel(link: LinkResponse, side: 'source' | 'target'): string {
		const kind = side === 'source' ? link.source_kind : link.target_kind;
		const id = side === 'source' ? link.source_id : link.target_id;
		const meta = link.metadata ?? {};

		if (kind === 'space') {
			const spaceName = spaceNameById.get(id);
			if (spaceName) return spaceName;
		}

		const candidateKeys =
			side === 'target'
				? ['label', 'target_label', 'title', 'name']
				: ['source_label', 'label', 'title', 'name'];
		for (const key of candidateKeys) {
			const val = meta[key];
			if (typeof val === 'string' && val.trim()) return val.trim();
		}

		if (kind === 'proposal' || kind === 'external') {
			return id;
		}

		return $t('spaces.links.fallbackTarget', {
			values: { kind: $t(`spaces.links.entityKinds.${kind}`) }
		});
	}

	function endpointHref(
		link: LinkResponse,
		side: 'source' | 'target'
	): { href: string; external: boolean } | null {
		const kind = side === 'source' ? link.source_kind : link.target_kind;
		const id = side === 'source' ? link.source_id : link.target_id;
		const linkedSpaceId = side === 'source' ? link.source_space_id : link.target_space_id;

		if (kind === 'external') {
			const safe = safeLinkUrl(id);
			return safe && /^(?:https?:\/\/|mailto:)/i.test(safe) ? { href: safe, external: true } : null;
		}
		const internal = resolveLinkEndpointHref(workspaceId, kind, id, linkedSpaceId);
		return internal ? { href: internal, external: false } : null;
	}
</script>

{#snippet linkRow(link: LinkResponse, side: 'source' | 'target')}
	{@const rel = relationMeta(link.relation_type)}
	{@const kind = side === 'source' ? link.source_kind : link.target_kind}
	{@const label = endpointDisplayLabel(link, side)}
	{@const target = endpointHref(link, side)}
	<li
		class="flex items-center justify-between gap-2 rounded-row border border-line bg-canvas px-3 py-2"
		data-testid={`universal-link-${link.id}`}
	>
		<div class="flex min-w-0 flex-1 flex-wrap items-center gap-2">
			<StatusChip tone={rel.tone}>{rel.label}</StatusChip>
			<span class="rounded-control bg-surface px-1.5 py-0.5 text-caption text-fg-muted">
				{$t(`spaces.links.entityKinds.${kind}`)}
			</span>
			{#if target}
				<!-- eslint-disable svelte/no-navigation-without-resolve -- dynamic universal target route or external URL -->
				<a
					href={target.href}
					target={target.external ? '_blank' : undefined}
					rel={target.external ? 'noopener noreferrer' : undefined}
					class="inline-flex min-w-0 items-center gap-1 truncate text-label font-medium text-fg hover:underline"
				>
					<span class="truncate">{label}</span>
					{#if target.external}
						<ExternalLink size={12} class="shrink-0 text-fg-muted" aria-hidden="true" />
					{/if}
				</a>
				<!-- eslint-enable svelte/no-navigation-without-resolve -->
			{:else}
				<span class="truncate text-label font-medium text-fg">{label}</span>
			{/if}
		</div>
		<button
			type="button"
			aria-label={$t('spaces.links.unlinkAria')}
			disabled={removingId === link.id}
			onclick={() => handleDeleteLink(link.id)}
			class="shrink-0 rounded-control p-1 text-fg-muted motion-safe:transition-colors hover:bg-danger-soft hover:text-danger disabled:opacity-50"
		>
			<Unlink size={14} aria-hidden="true" />
		</button>
	</li>
{/snippet}

{#snippet panelBody()}
	<div class="space-y-3">
		<div class="flex flex-wrap items-center justify-between gap-2">
			{#if !collapsible}
				<div>
					<h3 class="text-subhead font-semibold text-fg">{$t('spaces.links.title')}</h3>
					{#if !compact}
						<p class="mt-0.5 text-meta text-fg-muted">{$t('spaces.links.subtitle')}</p>
					{/if}
				</div>
			{:else}
				<p class="text-meta text-fg-muted">{$t('spaces.links.subtitle')}</p>
			{/if}
			{#if !adding}
				<Button
					size="sm"
					variant="secondary"
					onclick={openAddForm}
					data-testid="universal-links-add-btn"
				>
					<Plus size={14} aria-hidden="true" />
					{$t('spaces.links.addButton')}
				</Button>
			{/if}
		</div>

		{#if adding}
			<form
				class="space-y-3 rounded-card border border-line bg-surface p-3.5"
				onsubmit={handleCreateLink}
				data-testid="universal-links-form"
			>
				<div class="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
					<label class="block space-y-1">
						<span class="block text-caption font-medium text-fg">
							{$t('spaces.links.relationLabel')}
						</span>
						<select
							bind:value={relationType}
							class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg"
						>
							{#each linkRelationOptions as rel (rel.type)}
								<option value={rel.type}>{$t(rel.labelKey)}</option>
							{/each}
						</select>
					</label>

					<label class="block space-y-1">
						<span class="block text-caption font-medium text-fg">
							{$t('spaces.links.targetKindLabel')}
						</span>
						<select
							value={targetKind}
							onchange={handleTargetKindChange}
							class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg"
						>
							{#each linkEntityKindOptions as opt (opt.kind)}
								<option value={opt.kind}>{$t(opt.labelKey)}</option>
							{/each}
						</select>
					</label>
				</div>

				{#if targetKind === 'space'}
					<label class="block space-y-1">
						<span class="block text-caption font-medium text-fg">
							{$t('spaces.links.targetSpaceLabel')}
						</span>
						<select
							bind:value={targetId}
							class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg"
						>
							<option value="">{$t('spaces.links.targetSpacePlaceholder')}</option>
							{#each selectableTargetSpaces as candidate (candidate.id)}
								<option value={candidate.id}>{candidate.name}</option>
							{/each}
						</select>
					</label>
				{:else}
					{#if needsTargetSpace && selectableSpaces.length > 0}
						<label class="block space-y-1">
							<span class="block text-caption font-medium text-fg">
								{$t('uxWork.universalLinks.targetScopeLabel')}
							</span>
							<select
								value={targetSpaceId}
								onchange={handleTargetSpaceChange}
								data-testid="universal-links-target-space"
								class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg"
							>
								<option value="">{$t('uxWork.universalLinks.targetScopePlaceholder')}</option>
								{#each selectableSpaces as candidate (candidate.id)}
									<option value={candidate.id}>{candidate.name}</option>
								{/each}
							</select>
						</label>
					{/if}

					{#if supportsEntityPicker}
						<div class="space-y-2">
							<label class="block space-y-1">
								<span class="block text-caption font-medium text-fg">
									{$t('uxWork.universalLinks.searchEntityLabel')}
								</span>
								<input
									type="search"
									bind:value={entityQuery}
									oninput={scheduleEntitySearch}
									onkeydown={(event) => {
										if (event.key === 'Enter') {
											event.preventDefault();
											void runEntitySearch(entityQuery.trim());
										}
									}}
									placeholder={$t('uxWork.universalLinks.searchEntityPlaceholder')}
									data-testid="universal-links-entity-search"
									class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg placeholder:text-fg-muted"
								/>
							</label>

							{#if selectedEntityTitle && targetId}
								<p
									class="rounded-control border border-line bg-raised px-2.5 py-1 text-caption font-medium text-fg"
								>
									{$t('uxWork.universalLinks.selectedEntity', {
										values: { title: selectedEntityTitle }
									})}
								</p>
							{/if}

							{#if entitySearching}
								<p class="text-caption text-fg-muted" role="status">
									{$t('uxWork.universalLinks.searching')}
								</p>
							{:else if entityResults.length > 0}
								<ul
									class="max-h-36 space-y-1 overflow-auto rounded-control border border-line bg-raised p-1"
									data-testid="universal-links-entity-results"
								>
									{#each entityResults as candidate (candidate.id)}
										{@const selected = targetId === candidate.id}
										<li>
											<button
												type="button"
												aria-pressed={selected}
												onclick={() => selectCandidate(candidate)}
												class={`flex w-full items-center gap-2 rounded-control px-2 py-1.5 text-left text-meta motion-safe:transition-colors ${
													selected ? 'bg-selected font-medium text-fg' : 'text-fg hover:bg-surface'
												}`}
											>
												<span class="min-w-0 flex-1 truncate">{candidate.title}</span>
												{#if candidate.subtitle}
													<span class="shrink-0 text-caption text-fg-muted"
														>{candidate.subtitle}</span
													>
												{/if}
												{#if selected}
													<Check size={14} class="shrink-0 text-primary" aria-hidden="true" />
												{/if}
											</button>
										</li>
									{/each}
								</ul>
							{:else if entitySearched}
								<p class="text-caption text-fg-muted" role="status">
									{$t('uxWork.universalLinks.noResults')}
								</p>
							{/if}

							<button
								type="button"
								class="text-caption font-medium text-fg-muted underline hover:text-fg"
								onclick={() => (showManualId = !showManualId)}
							>
								{$t(
									showManualId
										? 'uxWork.universalLinks.hideManualId'
										: 'uxWork.universalLinks.manualIdToggle'
								)}
							</button>
						</div>
					{/if}

					{#if !supportsEntityPicker || showManualId}
						<div class="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
							<label class="block space-y-1">
								<span class="block text-caption font-medium text-fg">
									{targetKind === 'external'
										? $t('spaces.links.targetUrlLabel')
										: targetKind === 'proposal'
											? $t('spaces.links.targetProposalLabel')
											: $t('spaces.links.targetIdLabel')}
								</span>
								<input
									type={targetKind === 'external' ? 'url' : 'text'}
									bind:value={targetId}
									oninput={() => {
										selectedEntityTitle = '';
										formError = null;
									}}
									placeholder={targetKind === 'external'
										? $t('spaces.links.targetUrlPlaceholder')
										: targetKind === 'proposal'
											? $t('spaces.links.targetProposalPlaceholder')
											: $t('spaces.links.targetIdPlaceholderUuid')}
									class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg placeholder:text-fg-muted"
								/>
							</label>

							<label class="block space-y-1">
								<span class="block text-caption font-medium text-fg">
									{$t('spaces.links.targetLabelInput')}
								</span>
								<input
									type="text"
									bind:value={targetLabel}
									placeholder={$t('spaces.links.targetLabelPlaceholder')}
									class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg placeholder:text-fg-muted"
								/>
							</label>
						</div>
					{:else}
						<label class="block space-y-1">
							<span class="block text-caption font-medium text-fg">
								{$t('spaces.links.targetLabelInput')}
							</span>
							<input
								type="text"
								bind:value={targetLabel}
								placeholder={$t('spaces.links.targetLabelPlaceholder')}
								class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-meta text-fg placeholder:text-fg-muted"
							/>
						</label>
					{/if}
				{/if}

				{#if formError}
					<p class="text-caption text-danger" role="alert">{formError}</p>
				{/if}

				<div class="flex items-center justify-end gap-2">
					<Button size="sm" variant="text" onclick={() => (adding = false)} disabled={submitting}>
						{$t('common.cancel')}
					</Button>
					<Button
						size="sm"
						type="submit"
						variant="primary"
						loading={submitting}
						loadingLabel={$t('spaces.links.creating')}
					>
						{$t('spaces.links.createAction')}
					</Button>
				</div>
			</form>
		{/if}

		{#if loading}
			<p class="text-meta text-fg-muted">{$t('common.loading')}</p>
		{:else if loadError}
			<p class="text-meta text-danger" role="alert">{loadError}</p>
		{:else if outgoingLinks.length === 0 && incomingLinks.length === 0}
			<p class="text-meta text-fg-muted">{$t('spaces.links.empty')}</p>
		{:else}
			<div class="space-y-3">
				{#if outgoingLinks.length > 0}
					<div class="space-y-1.5">
						<div class="flex items-center gap-1.5 text-caption font-medium text-fg-muted">
							<ArrowUpRight size={13} aria-hidden="true" />
							<span>{$t('spaces.links.outgoing')} ({outgoingLinks.length})</span>
						</div>
						<ul class="space-y-1.5">
							{#each outgoingLinks as link (link.id)}
								{@render linkRow(link, 'target')}
							{/each}
						</ul>
					</div>
				{/if}

				{#if incomingLinks.length > 0}
					<div class="space-y-1.5">
						<div class="flex items-center gap-1.5 text-caption font-medium text-fg-muted">
							<ArrowDownLeft size={13} aria-hidden="true" />
							<span>{$t('spaces.links.incoming')} ({incomingLinks.length})</span>
						</div>
						<ul class="space-y-1.5">
							{#each incomingLinks as link (link.id)}
								{@render linkRow(link, 'source')}
							{/each}
						</ul>
					</div>
				{/if}
			</div>
		{/if}
	</div>
{/snippet}

{#if collapsible}
	<details
		open={defaultOpen}
		class="rounded-card border border-line bg-raised {compact ? 'p-4' : 'p-5'}"
		data-testid="universal-links-panel"
	>
		<summary class="flex cursor-pointer list-none items-center justify-between gap-2">
			<span class="inline-flex items-center gap-2 text-support font-semibold text-fg">
				<Link2 size={15} class="text-fg-muted" aria-hidden="true" />
				{$t('spaces.links.title')}
			</span>
			<span class="rounded-full bg-surface px-2 py-0.5 text-caption font-medium text-fg-muted">
				{links.length}
			</span>
		</summary>
		<div class="mt-3 border-t border-line pt-3">
			{@render panelBody()}
		</div>
	</details>
{:else}
	<section
		class="rounded-card border border-line bg-raised {compact ? 'p-4' : 'p-5'}"
		data-testid="universal-links-panel"
	>
		{@render panelBody()}
	</section>
{/if}
