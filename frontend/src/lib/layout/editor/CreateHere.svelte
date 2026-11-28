<svelte:options runes />

<script lang="ts">
	import { untrack } from 'svelte';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Segmented from '#lib/ui/segmented/Segmented.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Textarea from '#lib/ui/textarea/Textarea.svelte';
	import { layoutApi } from '../api';
	import LayoutView from '../LayoutView.svelte';
	import { errorMessage } from './labels';
	import StructureEditor from './StructureEditor.svelte';
	import type {
		LayoutSpec,
		LayoutSummary,
		LayoutValidationError,
		ScopeKind,
		SlotContextParams,
		SlotDescriptor
	} from '../types';
	import {
		errorLines,
		fromInstalledPackages,
		offeredScopes,
		parseSpec,
		placeable,
		refusalErrors,
		refusalLines,
		starterSpec,
		type OfferedScope
	} from './logic';

	/**
	 * "Create here": the per-slot panel that puts a layout into slot `slotId`. Choose a layout that
	 * already exists in the scope, or write one as JSON (server validate on every pause, live
	 * preview through the renderer), then save it and create the placement. Nothing here grants
	 * anything: every write is decided by the server.
	 */
	let {
		slotId,
		context,
		workspaceId,
		descriptor,
		onsaved,
		onclose
	}: {
		slotId: string;
		context: SlotContextParams;
		workspaceId: string;
		descriptor: SlotDescriptor;
		onsaved: () => void;
		onclose: () => void;
	} = $props();

	type Mode = 'existing' | 'json' | 'structure' | 'market';

	const scopes = $derived(offeredScopes(descriptor, context, workspaceId, $authStore.user?.role));
	let scopeKey = $state<string | null>(null);
	const scope = $derived<OfferedScope | null>(
		scopes.find((item) => `${item.kind}:${item.id}` === scopeKey) ?? scopes[0] ?? null
	);

	let mode = $state<Mode>('existing');
	let condition = $state('');
	let busy = $state(false);
	let failure = $state.raw<string[]>([]);
	// Errors of the last refused save, shown on the nodes of the structural mode.
	let refused = $state.raw<LayoutValidationError[]>([]);

	// Existing layouts: the chosen scope and the workspace above it (a workspace layout can be
	// placed at a project).
	let existing = $state.raw<LayoutSummary[]>([]);
	let existingLoading = $state(false);
	let pickedId = $state<string | null>(null);
	let pickedSpec = $state.raw<LayoutSpec | null>(null);

	// From market: layouts of installed packages that validate in this slot. The server places
	// them with the installation and refuses a user placement of one, so they are read-only here.
	let marketLayouts = $state.raw<LayoutSummary[]>([]);
	let marketLoading = $state(false);

	// JSON editor.
	let jsonText = $state(
		untrack(() => JSON.stringify(starterSpec(descriptor, Date.now().toString(36)), null, 2))
	);
	let verdict = $state.raw<{ valid: boolean; errors: LayoutValidationError[] } | null>(null);
	let syntaxError = $state(false);
	let validating = $state(false);

	// JSON text and structural mode edit the same draft.
	const drafting = $derived(mode === 'json' || mode === 'structure');
	const parsed = $derived(parseSpec(jsonText));
	const structural = $derived(
		parsed.ok && parsed.spec.root && typeof parsed.spec.root === 'object'
			? (parsed.spec as unknown as LayoutSpec)
			: null
	);
	const nodeErrors = $derived([...(verdict?.errors ?? []), ...refused]);
	const loose = $derived(nodeErrors.filter((error) => !error.path.startsWith('/root')));
	const jsonSpec = $derived(
		parsed.ok && verdict?.valid ? (parsed.spec as unknown as LayoutSpec) : null
	);
	const previewSpec = $derived(drafting ? jsonSpec : pickedSpec);
	const previewKey = $derived(drafting ? jsonText : (pickedId ?? ''));

	$effect(() => {
		const current = scope;
		if (!current) {
			existing = [];
			return;
		}
		let cancelled = false;
		existingLoading = true;
		const kinds: ScopeKind[] = [current.kind];
		const scopeIds: Record<string, string> = { [current.kind]: current.id };
		if (current.kind !== 'workspace' && descriptor.scope_kinds.includes('workspace')) {
			kinds.push('workspace');
			scopeIds.workspace = workspaceId;
		}
		void Promise.all(kinds.map((kind) => layoutApi.listLayouts(kind, scopeIds[kind])))
			.then((results) => {
				if (cancelled) return;
				existing = placeable(
					results.flatMap((result) => (result.code === 0 && result.data ? result.data.items : []))
				);
			})
			.catch(() => {
				if (!cancelled) existing = [];
			})
			.finally(() => {
				if (!cancelled) existingLoading = false;
			});
		return () => {
			cancelled = true;
		};
	});

	$effect(() => {
		if (mode !== 'market') return;
		const current = scope;
		if (!current) return;
		let cancelled = false;
		marketLoading = true;
		const kinds: ScopeKind[] = [current.kind];
		const scopeIds: Record<string, string> = { [current.kind]: current.id };
		if (current.kind !== 'workspace' && descriptor.scope_kinds.includes('workspace')) {
			kinds.push('workspace');
			scopeIds.workspace = workspaceId;
		}
		void (async () => {
			try {
				const lists = await Promise.all(
					kinds.map((kind) => layoutApi.listLayouts(kind, scopeIds[kind]))
				);
				const candidates = fromInstalledPackages(
					lists.flatMap((result) => (result.code === 0 && result.data ? result.data.items : []))
				);
				const fits = await Promise.all(
					candidates.map(async (item) => {
						const record = await layoutApi.getLayout(item.id);
						if (record.code !== 0 || !record.data) return null;
						const verdictOf = await layoutApi.validate({
							spec: record.data.spec,
							slot_id: slotId,
							scope_kind: current.kind,
							scope_id: current.id
						});
						return verdictOf.code === 0 && verdictOf.data?.valid ? item : null;
					})
				);
				if (!cancelled) marketLayouts = fits.filter((item): item is LayoutSummary => item !== null);
			} catch {
				if (!cancelled) marketLayouts = [];
			} finally {
				if (!cancelled) marketLoading = false;
			}
		})();
		return () => {
			cancelled = true;
		};
	});

	let pickToken = 0;
	async function pick(id: string | null) {
		pickedId = id;
		pickedSpec = null;
		failure = [];
		if (!id) return;
		const token = ++pickToken;
		const result = await layoutApi.getLayout(id);
		if (token !== pickToken) return;
		if (result.code === 0 && result.data) pickedSpec = result.data.spec;
		else failure = refusalLines(result);
	}

	let validateToken = 0;
	$effect(() => {
		if (!drafting) return;
		const text = jsonText;
		const current = scope;
		const attempt = parseSpec(text);
		if (!attempt.ok) {
			syntaxError = true;
			verdict = null;
			return;
		}
		syntaxError = false;
		const token = ++validateToken;
		validating = true;
		const timer = setTimeout(() => {
			layoutApi
				.validate({
					spec: attempt.spec,
					slot_id: slotId,
					...(current ? { scope_kind: current.kind, scope_id: current.id } : {})
				})
				.then((result) => {
					if (token !== validateToken) return;
					verdict =
						result.code === 0 && result.data
							? result.data
							: {
									valid: false,
									errors: [{ path: '', code: result.error_code ?? 'request_failed' }]
								};
				})
				.catch(() => {
					if (token === validateToken) {
						verdict = { valid: false, errors: [{ path: '', code: 'request_failed' }] };
					}
				})
				.finally(() => {
					if (token === validateToken) validating = false;
				});
		}, 400);
		return () => clearTimeout(timer);
	});

	const canPlace = $derived(
		!busy &&
			scope !== null &&
			mode !== 'market' &&
			(mode === 'existing' ? pickedId !== null : jsonSpec !== null && !validating)
	);

	async function place() {
		if (!scope || busy) return;
		busy = true;
		failure = [];
		refused = [];
		try {
			let layoutId = pickedId;
			if (drafting) {
				if (!parsed.ok) return;
				const saved = await layoutApi.createLayout({
					scope_kind: scope.kind,
					scope_id: scope.id,
					spec: parsed.spec
				});
				if (saved.code !== 0 || !saved.data) {
					failure = refusalLines(saved);
					refused = refusalErrors(saved);
					return;
				}
				layoutId = saved.data.id;
			}
			if (!layoutId) return;
			const trimmed = condition.trim();
			const placed = await layoutApi.createPlacement({
				slot_id: slotId,
				scope_kind: scope.kind,
				scope_id: scope.id,
				layout_id: layoutId,
				...(trimmed ? { condition: trimmed } : {})
			});
			if (placed.code !== 0) {
				failure = refusalLines(placed);
				if (drafting) {
					// The layout is saved; from here on it is listed under "Use a layout".
					mode = 'existing';
					await pick(layoutId);
				}
				return;
			}
			onsaved();
		} catch {
			failure = ['request_failed'];
		} finally {
			busy = false;
		}
	}

	const modeOptions = $derived<{ value: Mode; label: string }[]>([
		{ value: 'existing', label: $t('layout.editor.modeExisting') },
		{ value: 'json', label: $t('layout.editor.modeJson') },
		{ value: 'structure', label: $t('layout.editor.modeStructure') },
		{ value: 'market', label: $t('layout.editor.modeMarket') }
	]);

	/** Why Place is off, in words; `undefined` while it is on or only busy. */
	const placeReason = $derived.by<string | undefined>(() => {
		if (canPlace || busy || scope === null) return undefined;
		if (mode === 'market') return $t('layout.editor.placeNeedsMarket');
		if (mode === 'existing') return $t('layout.editor.placeNeedsLayout');
		if (validating) return $t('layout.editor.placeValidating');
		return $t('layout.editor.placeNeedsValid');
	});

	const scopeOptions = $derived(
		scopes.map((item) => ({
			value: `${item.kind}:${item.id}`,
			label: $t(`layout.editor.scope.${item.kind}`)
		}))
	);
	const marketOptions = $derived(
		marketLayouts.map((item) => ({ value: item.id, label: item.layout_key, meta: item.scope_kind }))
	);
	const layoutOptions = $derived(
		existing.map((item) => ({ value: item.id, label: item.layout_key, meta: item.scope_kind }))
	);
</script>

<div
	class="min-w-0 rounded-card border border-line bg-raised p-3"
	data-layout-editor={slotId}
	role="group"
	aria-label={$t('layout.editor.title')}
>
	<div class="mb-3 flex flex-wrap items-center justify-between gap-2">
		<h3 class="text-support font-semibold text-fg">{$t('layout.editor.title')}</h3>
		<button type="button" class="text-meta text-fg-muted hover:text-fg" onclick={onclose}>
			{$t('layout.editor.close')}
		</button>
	</div>

	{#if scopes.length === 0}
		<p class="text-support text-fg-muted">{$t('layout.editor.noScope')}</p>
	{:else}
		<div class="mb-3 flex flex-wrap items-end gap-3">
			<div class="min-w-48">
				<Select
					label={$t('layout.editor.scopeLabel')}
					value={scope ? `${scope.kind}:${scope.id}` : null}
					options={scopeOptions}
					onchange={(value) => (scopeKey = value)}
				/>
			</div>
			<div class="min-w-72 flex-1">
				<Segmented
					label={$t('layout.editor.modeLabel')}
					width="fill"
					overflow="scroll"
					value={mode}
					options={modeOptions}
					onchange={(value) => {
						mode = value;
						void pick(null);
					}}
				/>
			</div>
		</div>

		<div class="grid min-w-0 gap-3 lg:grid-cols-2">
			<div class="min-w-0">
				{#if mode === 'market'}
					<p class="mb-2 text-meta text-fg-muted" data-layout-editor-market-note>
						{$t('market.fromMarketNote')}
					</p>
					{#if marketLoading}
						<p class="text-support text-fg-muted">{$t('layout.editor.loading')}</p>
					{:else if marketOptions.length === 0}
						<p class="text-support text-fg-muted" data-layout-editor-market-empty>
							{$t('market.fromMarketEmpty')}
						</p>
					{:else}
						<Select
							label={$t('market.fromMarketPick')}
							value={pickedId}
							options={marketOptions}
							onchange={(value) => void pick(value)}
						/>
					{/if}
				{:else if mode === 'existing'}
					{#if existingLoading}
						<p class="text-support text-fg-muted">{$t('layout.editor.loading')}</p>
					{:else if layoutOptions.length === 0}
						<p class="text-support text-fg-muted" data-layout-editor-empty>
							{$t('layout.editor.noLayouts')}
						</p>
					{:else}
						<Select
							label={$t('layout.editor.pickLabel')}
							value={pickedId}
							options={layoutOptions}
							onchange={(value) => void pick(value)}
						/>
					{/if}
				{:else if mode === 'structure'}
					{#if structural}
						<StructureEditor
							spec={structural}
							errors={nodeErrors}
							slot={descriptor}
							onchange={(next) => {
								refused = [];
								jsonText = JSON.stringify(next, null, 2);
							}}
						/>
						<div class="mt-2 text-meta" aria-live="polite" data-layout-editor-verdict>
							{#if validating}
								<p class="text-fg-muted">{$t('layout.editor.validating')}</p>
							{:else if verdict?.valid}
								<p class="text-success">{$t('layout.editor.valid')}</p>
							{:else if loose.length > 0}
								<ul class="text-danger">
									{#each loose as error, index (index)}
										<li title={error.code}>{errorMessage(error, $t)}</li>
									{/each}
								</ul>
							{/if}
						</div>
					{:else}
						<p class="text-support text-danger">{$t('layout.editor.syntax')}</p>
					{/if}
				{:else}
					<Textarea
						label={$t('layout.editor.jsonLabel')}
						rows={16}
						spellcheck={false}
						bind:value={jsonText}
					/>
					<div class="mt-2 text-meta" aria-live="polite" data-layout-editor-verdict>
						{#if syntaxError}
							<p class="text-danger">{$t('layout.editor.syntax')}</p>
						{:else if validating}
							<p class="text-fg-muted">{$t('layout.editor.validating')}</p>
						{:else if verdict?.valid}
							<p class="text-success">{$t('layout.editor.valid')}</p>
						{:else if verdict}
							<ul class="text-danger">
								{#each errorLines(verdict.errors) as line, index (index)}
									<li class="break-all font-mono">{line}</li>
								{/each}
							</ul>
						{/if}
					</div>
				{/if}
			</div>
			<div class="min-w-0 rounded-control border border-dashed border-line p-2" data-layout-preview>
				<p class="mb-1 text-meta text-fg-muted">{$t('layout.editor.preview')}</p>
				{#if previewSpec}
					{#key previewKey}
						<svelte:boundary>
							<LayoutView spec={previewSpec} {context} {workspaceId} installations={{}} />
							{#snippet failed()}
								<p class="text-meta text-fg-muted">{$t('layout.failed')}</p>
							{/snippet}
						</svelte:boundary>
					{/key}
				{:else}
					<p class="text-support text-fg-muted">{$t('layout.editor.previewEmpty')}</p>
				{/if}
			</div>
		</div>

		<div class="mt-3 flex flex-wrap items-end gap-3">
			<div class="min-w-56 flex-1">
				<TextField
					label={$t('layout.editor.conditionLabel')}
					helper={$t('layout.editor.conditionHelp')}
					bind:value={condition}
					spellcheck={false}
				/>
			</div>
			<Button
				variant="primary"
				loading={busy}
				disabled={!canPlace}
				disabledReason={placeReason}
				onclick={() => void place()}
			>
				{drafting ? $t('layout.editor.saveAndPlace') : $t('layout.editor.place')}
			</Button>
		</div>

		{#if failure.length > 0}
			<ul class="mt-2 text-meta text-danger" role="alert" data-layout-editor-error>
				{#each failure as line, index (index)}
					<li class="break-all font-mono">{line}</li>
				{/each}
			</ul>
		{/if}
	{/if}
</div>
