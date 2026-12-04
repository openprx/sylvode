<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import ArrowDownLeft from '@lucide/svelte/icons/arrow-down-left';
	import ArrowUpRight from '@lucide/svelte/icons/arrow-up-right';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import Link2 from '@lucide/svelte/icons/link-2';
	import Plus from '@lucide/svelte/icons/plus';
	import Unlink from '@lucide/svelte/icons/unlink';
	import Button from '#lib/ui/button/Button.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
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
	let formError = $state<string | null>(null);

	let loadGen = 0;

	const availableSpaces = $derived(spaces ?? fetchedSpaces);
	const spaceNameById = $derived(new Map(availableSpaces.map((s) => [s.id, s.name])));

	const selectableTargetSpaces = $derived(
		availableSpaces.filter(
			(s) => !s.is_system_root && !(entityKind === 'space' && s.id === entityId)
		)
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

	$effect(() => {
		const ws = workspaceId;
		const ek = entityKind;
		const eid = entityId;
		if (!ws || !eid) return;
		void loadPanel(ws, ek, eid);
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

	function openAddForm() {
		formError = null;
		relationType = 'relates_to';
		targetKind = selectableTargetSpaces.length > 0 ? 'space' : 'external';
		targetId = targetKind === 'space' ? (selectableTargetSpaces[0]?.id ?? '') : '';
		targetLabel = '';
		adding = true;
	}

	function handleTargetKindChange(event: Event & { currentTarget: HTMLSelectElement }) {
		targetKind = event.currentTarget.value as LinkEntityKind;
		targetId = targetKind === 'space' ? (selectableTargetSpaces[0]?.id ?? '') : '';
		formError = null;
	}

	async function handleCreateLink(event: SubmitEvent) {
		event.preventDefault();
		if (submitting) return;
		const trimmedTarget = targetId.trim();
		if (!trimmedTarget) {
			formError = $t('spaces.links.targetRequired');
			return;
		}

		submitting = true;
		formError = null;

		const labelText =
			targetLabel.trim() ||
			(targetKind === 'space' ? (spaceNameById.get(trimmedTarget) ?? '') : '');

		const res = await createLink(workspaceId, {
			source_kind: entityKind,
			source_id: entityId,
			source_space_id: spaceId ?? undefined,
			target_kind: targetKind,
			target_id: trimmedTarget,
			target_space_id: targetKind === 'space' ? trimmedTarget : undefined,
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
