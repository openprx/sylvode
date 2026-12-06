<script lang="ts">
	// One Forms Bridge card on a Page (`versions/v0.7-forms-bridge.md` "Web 交互"): a Reference is
	// a light card (title, type, permission badge, source link); an Embed also shows the target's
	// content when the request-time `permission_state` allows viewing, otherwise a placeholder.
	// Target reads come from `loadEmbedContent`, which asks Forms for nothing without `form.view`.
	import { untrack } from 'svelte';
	import { projectsApi } from '#lib/api/projects.js';
	import { t } from 'svelte-i18n';
	import { resolve } from '$app/paths';
	import {
		FORMS_EMBED_READS,
		PERMISSION_BADGE_KEYS,
		REFERENCE_MODE_KEYS,
		TARGET_TYPE_KEYS,
		canViewTarget,
		loadEmbedContent,
		permissionBadge,
		type AvailableReference,
		type EmbedContent,
		type ReferenceMode
	} from '#lib/flow/slash-bridge.js';

	interface Props {
		scopeId: string;
		reference: AvailableReference;
		mode: ReferenceMode;
		readOnly?: boolean;
		onremove?: (referenceId: string) => void;
	}

	let { scopeId, reference, mode, readOnly = false, onremove }: Props = $props();

	let sourceWorkspaceId = $state<string | null>(null);
	let content = $state<EmbedContent | null>(null);
	let loading = $state(false);
	let sourceFailed = $state(false);
	let loadToken = 0;

	const badge = $derived(permissionBadge(reference.permission_state));
	const viewable = $derived(canViewTarget(reference.permission_state));
	const modeTooltipKey = $derived(
		mode === 'embed' ? 'flow.canvas.slashMenu.embedNote' : 'flow.canvas.slashMenu.referenceNote'
	);

	async function loadTarget(ref: AvailableReference): Promise<void> {
		const token = ++loadToken;
		loading = true;
		sourceFailed = false;
		sourceWorkspaceId = null;
		content = null;
		const loaded = await loadEmbedContent(ref, FORMS_EMBED_READS);
		if (token !== loadToken) return;
		content = loaded;
		if (loaded.kind === 'form' || loaded.kind === 'record') {
			try {
				const project = await projectsApi.get(loaded.projectId);
				if (token !== loadToken) return;
				if (project.code === 0 && project.data?.workspace_id) {
					sourceWorkspaceId = project.data.workspace_id;
				} else {
					sourceFailed = true;
				}
			} catch {
				if (token !== loadToken) return;
				sourceFailed = true;
			}
		}
		loading = false;
	}

	$effect(() => {
		const ref = reference;
		void ref.reference_id;
		untrack(() => {
			void loadTarget(ref);
		});
		return () => {
			loadToken += 1;
		};
	});

	const linkClass =
		'inline-flex min-h-11 items-center rounded-control px-2 text-support font-medium text-fg underline';

	const badgeClass: Record<string, string> = {
		controlled: 'bg-surface text-fg',
		read_only: 'bg-surface text-fg',
		unconfigured: 'bg-warning-soft text-fg',
		no_access: 'bg-danger-soft text-danger'
	};
</script>

<article
	class="not-prose my-3 rounded-card border border-line bg-raised p-4"
	data-testid="flow-bridge-card"
	data-source-scope={scopeId}
	data-mode={mode}
	data-reference-id={reference.reference_id}
	data-target-type={reference.target_type}
	data-permission={badge}
>
	<div class="flex flex-wrap items-start gap-2">
		<div class="min-w-0 flex-1">
			<p class="text-meta font-medium uppercase tracking-wide text-fg-muted">
				<span title={$t(modeTooltipKey)} data-testid="flow-bridge-mode-badge">
					{$t(REFERENCE_MODE_KEYS[mode])}
				</span>
				· {$t(TARGET_TYPE_KEYS[reference.target_type])}
			</p>
			<h3 class="truncate text-support font-semibold text-fg" data-testid="flow-bridge-card-title">
				{reference.title || $t('flow.bridge.card.untitled')}
			</h3>
		</div>
		<span
			class="rounded-control px-2 py-0.5 text-meta font-medium {badgeClass[badge]}"
			data-testid="flow-bridge-card-permission"
		>
			{$t(PERMISSION_BADGE_KEYS[badge])}
		</span>
	</div>

	{#if mode === 'embed'}
		<div class="mt-3" data-testid="flow-bridge-embed-body" aria-live="polite">
			{#if !viewable || content?.kind === 'restricted'}
				<p class="text-support text-fg-muted" data-testid="flow-bridge-embed-restricted">
					{$t('flow.bridge.card.restricted')}
				</p>
			{:else if !content}
				<p class="text-support text-fg-muted">{$t('common.loading')}</p>
			{:else if content.kind === 'failed'}
				<div class="flex flex-wrap items-center gap-2">
					<p class="text-support text-danger" role="alert">
						{$t('flow.bridge.card.contentFailed')}
					</p>
					<button
						type="button"
						class={linkClass}
						data-testid="flow-bridge-card-retry"
						onclick={() => void loadTarget(reference)}
					>
						{$t('flow.canvas.slashMenu.retry')}
					</button>
				</div>
			{:else if content.kind === 'record'}
				{#if content.fields.length === 0}
					<p class="text-support text-fg-muted">{$t('flow.bridge.card.emptyRecord')}</p>
				{:else}
					<dl class="grid grid-cols-1 gap-x-4 gap-y-1 text-support sm:grid-cols-[auto_1fr]">
						{#each content.fields as field, idx (`${idx}:${field.label}`)}
							<dt class="font-medium text-fg-muted">{field.label}</dt>
							<dd class="break-words text-fg">{field.value}</dd>
						{/each}
					</dl>
				{/if}
			{:else if content.kind === 'form'}
				<p class="text-support text-fg">
					{content.description || $t('flow.bridge.card.noDescription')}
				</p>
				<p class="mt-1 text-meta text-fg-muted">
					{$t('flow.bridge.card.fieldCount', { values: { count: content.fieldCount } })}
				</p>
			{/if}
		</div>
	{/if}

	<div class="mt-3 flex flex-wrap items-center gap-2">
		{#if content?.kind === 'record' && sourceWorkspaceId}
			<a
				href={resolve(
					'/(app)/workspace/[workspaceId]/projects/[projectId]/forms/records/[recordId]',
					{
						workspaceId: sourceWorkspaceId!,
						projectId: content.projectId,
						recordId: reference.target_id
					}
				)}
				class={linkClass}
				data-testid="flow-bridge-card-source"
			>
				{$t('flow.bridge.card.openSource')}
			</a>
		{:else if content?.kind === 'form' && sourceWorkspaceId}
			<!-- The path is resolve()d; only the ?form= query that selects the form is appended. -->
			<!-- eslint-disable svelte/no-navigation-without-resolve -->
			<a
				href={resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms', {
					workspaceId: sourceWorkspaceId!,
					projectId: content.projectId
				}) + `?form=${encodeURIComponent(content.formId)}`}
				class={linkClass}
				data-testid="flow-bridge-card-source"
			>
				{$t('flow.bridge.card.openSource')}
			</a>
			<!-- eslint-enable svelte/no-navigation-without-resolve -->
		{:else if viewable && loading}
			<span class="text-meta text-fg-muted" data-testid="flow-bridge-card-source-loading">
				{$t('uxWork.flow.sourceLinkLoading')}
			</span>
		{:else if viewable && (sourceFailed || (mode === 'reference' && content?.kind === 'failed'))}
			<span class="inline-flex items-center gap-2 text-meta text-fg-muted">
				<span>{$t('uxWork.flow.sourceLinkFailed')}</span>
				<button
					type="button"
					class={linkClass}
					data-testid="flow-bridge-card-source-retry"
					onclick={() => void loadTarget(reference)}
				>
					{$t('flow.canvas.slashMenu.retry')}
				</button>
			</span>
		{/if}
		{#if !readOnly && onremove}
			<button
				type="button"
				class="ml-auto inline-flex min-h-11 items-center rounded-control px-3 text-label font-medium text-danger hover:bg-danger-soft"
				data-testid="flow-bridge-card-remove"
				onclick={() => onremove(reference.reference_id)}
			>
				{$t('flow.bridge.card.remove')}
			</button>
		{/if}
	</div>
</article>
