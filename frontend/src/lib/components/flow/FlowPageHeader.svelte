<svelte:options runes />

<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { t } from 'svelte-i18n';
	import { authStore } from '#lib/stores/auth.js';
	import { get } from 'svelte/store';
	import { FlowMutationIntents } from '#lib/flow/social-actions.js';
	import {
		appearanceBlobUrl,
		flowApi,
		publicAppearanceUrl,
		type FlowAppearance,
		type FlowObjectView
	} from '#lib/api/flow.js';
	import { COVER_GALLERIES, PAGE_EMOJIS, galleryBackground } from '#lib/flow/appearance.js';
	import { flowErrorFromResult } from '#lib/flow/command-service.js';
	import { flowErrorDetailKey } from '#lib/flow/errors.js';
	import FlowObjectIcon from './FlowObjectIcon.svelte';
	import { focusFromKeyboard, notePointerModality, noteTabKey } from './flow-page-tools.js';

	interface Crumb {
		id: string;
		title: string;
		appearance?: FlowAppearance;
	}

	interface Props {
		scopeId: string;
		objectId: string;
		title: string;
		readOnly: boolean;
		appearance?: FlowAppearance | null;
		/** Public page: images load through the share token and nothing is editable. */
		publicToken?: string | null;
		onTitle?: (value: string) => void;
		onTitleEditing?: (editing: boolean) => void;
		onAppearance?: (appearance: FlowAppearance) => void;
	}

	let {
		scopeId,
		objectId,
		title,
		readOnly,
		appearance = null,
		publicToken = null,
		onTitle,
		onTitleEditing,
		onAppearance
	}: Props = $props();

	let titleInput = $state<HTMLTextAreaElement | null>(null);
	/** Pointer focus on the title: Chromium still matches `:focus-visible`, so the ring stays off. */
	let titlePointer = $state(false);
	let titleFocused = $state(false);
	let titleComposing = $state(false);
	function resizeTitle(): void {
		if (!titleInput) return;
		titleInput.style.height = 'auto';
		titleInput.style.height = `${titleInput.scrollHeight}px`;
	}
	$effect(() => {
		void title;
		resizeTitle();
	});

	let crumbs = $state<Crumb[]>([]);
	let menu = $state<'icon' | 'cover' | null>(null);
	let appearanceMenuRoot = $state<HTMLDivElement | null>(null);
	let failureKey = $state<string | null>(null);
	let coverUrl = $state<string | null>(null);
	let repositioning = $state(false);
	let dragging = $state(false);
	let draftPosition = $state<number | null>(null);

	const routeWorkspaceId = $derived((page.params as { workspaceId?: string }).workspaceId ?? null);
	const cover = $derived(appearance?.cover ?? null);
	const position = $derived(draftPosition ?? cover?.position ?? 0.5);
	const gallery = $derived(cover?.kind === 'gallery' ? galleryBackground(cover.gallery_id) : null);

	function crumbHref(id: string): string {
		return routeWorkspaceId
			? resolve('/(app)/workspace/[workspaceId]/flow/[objectId]', {
					workspaceId: routeWorkspaceId,
					objectId: id
				})
			: resolve('/(app)/flow/[objectId]', { objectId: id });
	}

	$effect(() => {
		const id = objectId;
		let active = true;
		crumbs = [];
		repositioning = false;
		dragging = false;
		draftPosition = null;
		void loadCrumbs(id).then((next) => {
			if (active) crumbs = next;
		});
		return () => {
			active = false;
		};
	});

	$effect(() => {
		const token = publicToken;
		const asset = cover?.kind === 'upload' ? cover.asset_id : null;
		coverUrl = null;
		if (!asset) return;
		if (token) {
			coverUrl = publicAppearanceUrl(token, asset);
			return;
		}
		let active = true;
		void appearanceBlobUrl(objectId, asset).then((url) => {
			if (active) coverUrl = url;
		});
		return () => {
			active = false;
		};
	});

	async function loadCrumbs(startId: string): Promise<Crumb[]> {
		if (publicToken) return [];
		const chain: Crumb[] = [];
		let current = startId;
		for (let depth = 0; depth < 32; depth += 1) {
			const result = await flowApi.getObject(current);
			if (result.code !== 0 || !result.data) break;
			const object: FlowObjectView = result.data;
			if (object.id !== startId && object.object_type !== 'navigator') {
				chain.unshift({
					id: object.id,
					title: object.title,
					appearance: object.appearance
				});
			}
			if (!object.parent_id || object.object_type === 'navigator') break;
			current = object.parent_id;
		}
		return chain;
	}

	function withAppearance(patch: FlowAppearance): FlowAppearance {
		return { ...(appearance ?? {}), ...patch };
	}

	const appearanceIntents = new FlowMutationIntents();
	function appearanceOperation(kind: string) {
		return `${get(authStore).user?.id ?? ''}:${objectId}:${kind}`;
	}

	async function save(next: FlowAppearance): Promise<void> {
		if (readOnly) return;
		failureKey = null;
		const actor = get(authStore).user?.id,
			target = objectId;
		const op = appearanceOperation('appearance');
		const result = await flowApi.setAppearance(target, next, appearanceIntents.key(op, next));
		if (actor !== get(authStore).user?.id || target !== objectId) return;
		if (result.code !== 0 || !result.data) {
			failureKey = flowErrorDetailKey(flowErrorFromResult(result));
			return;
		}
		appearanceIntents.complete(op);
		onAppearance?.(result.data);
		menu = null;
	}

	async function onUpload(event: Event, kind: 'icon' | 'cover'): Promise<void> {
		if (readOnly) return;
		const actor = get(authStore).user?.id,
			target = objectId;
		const input = event.currentTarget;
		if (!(input instanceof HTMLInputElement)) return;
		const file = input.files?.[0];
		input.value = '';
		if (!file) return;
		const data = await file.arrayBuffer();
		const bytes = new Uint8Array(data);
		let binary = '';
		for (const byte of bytes) binary += String.fromCharCode(byte);
		if (readOnly || actor !== get(authStore).user?.id || target !== objectId) return;
		const encoded = btoa(binary),
			op = appearanceOperation(`upload:${kind}`);
		const result = await flowApi.uploadAppearance(
			objectId,
			encoded,
			appearanceIntents.key(op, encoded)
		);
		if (actor !== get(authStore).user?.id || target !== objectId) return;
		if (result.code !== 0 || !result.data) {
			failureKey = flowErrorDetailKey(flowErrorFromResult(result));
			return;
		}
		appearanceIntents.complete(op);
		if (kind === 'icon') {
			await save(withAppearance({ icon: { kind: 'image', asset_id: result.data.asset_id } }));
		} else {
			await save(
				withAppearance({
					cover: { kind: 'upload', asset_id: result.data.asset_id, position }
				})
			);
		}
	}

	function onCoverPointer(event: PointerEvent): void {
		const target = event.currentTarget;
		if (!(target instanceof HTMLElement)) return;
		const rect = target.getBoundingClientRect();
		const next = Math.min(1, Math.max(0, (event.clientY - rect.top) / Math.max(rect.height, 1)));
		draftPosition = next;
	}

	async function finishReposition(): Promise<void> {
		const nextPos = draftPosition ?? cover?.position ?? 0.5;
		repositioning = false;
		dragging = false;
		draftPosition = null;
		if (cover && nextPos !== cover.position) {
			await save(withAppearance({ cover: { ...cover, position: nextPos } }));
		}
	}

	function cancelReposition(): void {
		repositioning = false;
		dragging = false;
		draftPosition = null;
	}
	function handleWindowKeydown(event: KeyboardEvent): void {
		noteTabKey(event);
		if (event.key === 'Escape' && menu !== null) {
			event.preventDefault();
			menu = null;
		}
	}

	function handleWindowPointerDown(event: PointerEvent): void {
		if (menu === null || !appearanceMenuRoot) return;
		if (event.target instanceof Node && !appearanceMenuRoot.contains(event.target)) {
			menu = null;
		}
	}
</script>

<svelte:window
	onresize={resizeTitle}
	onkeydown={handleWindowKeydown}
	onpointerdown={handleWindowPointerDown}
/>

<header class="flow-page-header bg-canvas" data-testid="flow-page-header" data-scope-id={scopeId}>
	{#if cover}
		<div class="group relative h-48 w-full overflow-hidden" data-testid="flow-page-cover">
			{#if gallery}
				<div
					class="h-[200%] w-full"
					style:background={gallery}
					style:transform={`translateY(-${position * 50}%)`}
				></div>
			{:else if coverUrl}
				<img
					src={coverUrl}
					alt=""
					class="h-[200%] w-full object-cover"
					style:object-position={`center ${position * 100}%`}
					style:transform={`translateY(-${position * 50}%)`}
				/>
			{/if}
			{#if !readOnly}
				{#if repositioning}
					<div
						class="absolute inset-0 cursor-ns-resize select-none"
						role="slider"
						tabindex={0}
						aria-label={$t('flow.personal.coverPosition')}
						aria-valuemin={0}
						aria-valuemax={100}
						aria-valuenow={Math.round(position * 100)}
						onkeydown={(event) => {
							if (readOnly || !cover) return;
							if (event.key === 'Escape') {
								event.preventDefault();
								cancelReposition();
								return;
							}
							const delta =
								event.key === 'ArrowUp' || event.key === 'ArrowRight'
									? 0.05
									: event.key === 'ArrowDown' || event.key === 'ArrowLeft'
										? -0.05
										: null;
							if (delta === null && event.key !== 'Home' && event.key !== 'End') return;
							event.preventDefault();
							const next =
								event.key === 'Home'
									? 0
									: event.key === 'End'
										? 1
										: Math.min(1, Math.max(0, position + (delta ?? 0)));
							draftPosition = next;
						}}
						onpointerdown={(event) => {
							if (readOnly) return;
							dragging = true;
							event.currentTarget.setPointerCapture(event.pointerId);
							onCoverPointer(event);
						}}
						onpointermove={(event) => {
							if (!dragging || readOnly) return;
							onCoverPointer(event);
						}}
						onpointerup={(event) => {
							if (!dragging || readOnly) return;
							onCoverPointer(event);
							dragging = false;
						}}
						onpointercancel={() => {
							dragging = false;
						}}
					>
						<div
							class="pointer-events-none absolute inset-x-0 top-1/2 flex -translate-y-1/2 justify-center"
						>
							<span class="rounded-control bg-black/55 px-3 py-1 text-meta text-white">
								{$t('uxWork.flow.repositionHint')}
							</span>
						</div>
					</div>
					<div class="absolute right-4 bottom-3 z-10 flex items-center gap-2">
						<button
							type="button"
							class="rounded-control bg-black/65 px-3 py-1 text-meta font-medium text-white hover:bg-black/80"
							onclick={finishReposition}
							data-testid="flow-cover-reposition-done"
						>
							{$t('uxWork.flow.doneReposition')}
						</button>
						<button
							type="button"
							class="rounded-control bg-black/45 px-2.5 py-1 text-meta text-white hover:bg-black/65"
							onclick={cancelReposition}
						>
							{$t('common.cancel')}
						</button>
					</div>
				{:else}
					<button
						type="button"
						class="absolute right-4 bottom-3 rounded-control bg-black/50 px-2.5 py-1 text-meta text-white opacity-0 transition group-focus-within:opacity-100 group-hover:opacity-100 hover:bg-black/70 focus:opacity-100 pointer-coarse:opacity-100"
						data-testid="flow-cover-reposition-start"
						onclick={() => {
							draftPosition = cover?.position ?? 0.5;
							repositioning = true;
						}}
					>
						{$t('uxWork.flow.repositionCover')}
					</button>
				{/if}
			{/if}
		</div>
	{/if}

	<div class="flow-page-measure pt-6">
		{#if crumbs.length > 0}
			<nav
				class="mb-3 flex flex-wrap items-center gap-1 text-support text-fg-muted"
				aria-label={$t('flow.header.breadcrumbs')}
			>
				{#each crumbs as crumb, index (crumb.id)}
					{#if index > 0}<span aria-hidden="true">/</span>{/if}
					<!-- eslint-disable-next-line svelte/no-navigation-without-resolve -- crumbHref calls resolve(...) -->
					<a class="inline-flex items-center gap-1 hover:underline" href={crumbHref(crumb.id)}>
						<FlowObjectIcon appearance={crumb.appearance} objectId={crumb.id} />
						<span>{crumb.title || $t('flow.nav.untitled')}</span>
					</a>
				{/each}
			</nav>
		{/if}

		{#if appearance?.icon}
			<div class="mb-2">
				<FlowObjectIcon {appearance} {objectId} size="lg" />
			</div>
		{/if}

		<div class="flex flex-col items-start gap-2">
			<textarea
				bind:this={titleInput}
				value={title}
				rows={1}
				oninput={(event) => {
					const target = event.currentTarget;
					const value = target.value.replace(/[\r\n]+/g, ' ');
					if (target.value !== value) target.value = value;
					onTitle?.(value);
					resizeTitle();
				}}
				onkeydown={(event) => {
					if (event.key === 'Enter' && !event.isComposing) {
						event.preventDefault();
						event.currentTarget.blur();
					}
				}}
				onpointerdown={() => {
					notePointerModality();
					titlePointer = true;
				}}
				onfocus={() => {
					titlePointer = !focusFromKeyboard();
					titleFocused = true;
					onTitleEditing?.(true);
				}}
				onfocusout={() => {
					titlePointer = false;
					titleFocused = false;
					if (!titleComposing) onTitleEditing?.(false);
				}}
				oncompositionstart={() => {
					titleComposing = true;
					onTitleEditing?.(true);
				}}
				oncompositionend={() => {
					titleComposing = false;
					if (!titleFocused) onTitleEditing?.(false);
				}}
				data-pointer-focus={titlePointer ? 'true' : undefined}
				readonly={readOnly}
				placeholder={$t('flow.titlePlaceholder')}
				aria-label={$t('flow.personal.pageTitle')}
				class="page-title w-full min-w-0 resize-none overflow-hidden border-none bg-transparent text-metric leading-tight font-semibold text-fg"
			></textarea>
		</div>

		{#if !readOnly}
			<div bind:this={appearanceMenuRoot} class="mt-2 flex flex-wrap items-start gap-x-3 gap-y-1">
				<div class="relative">
					<button
						type="button"
						class="appearance-action text-label text-fg-muted hover:text-fg"
						data-testid="flow-add-icon"
						aria-expanded={menu === 'icon'}
						onclick={() => (menu = menu === 'icon' ? null : 'icon')}
					>
						{appearance?.icon ? $t('flow.header.changeIcon') : $t('flow.header.addIcon')}
					</button>
					{#if menu === 'icon'}
						<div
							class="absolute z-20 mt-1 w-72 max-w-[calc(100vw-2rem)] rounded-float border border-overlay-line bg-overlay p-3 shadow-overlay"
						>
							<div class="grid grid-cols-8 gap-1">
								{#each PAGE_EMOJIS as emoji (emoji)}
									<button
										type="button"
										class="rounded p-1 text-title hover:bg-surface"
										onclick={() => save(withAppearance({ icon: { kind: 'emoji', emoji } }))}
									>
										{emoji}
									</button>
								{/each}
							</div>
							<div
								class="mt-2.5 flex flex-wrap items-center justify-between gap-2 border-t border-line pt-2.5"
							>
								<label
									class="inline-flex cursor-pointer items-center justify-center rounded-control border border-input bg-raised px-2.5 py-1.5 text-meta font-medium text-fg hover:bg-surface"
								>
									{$t('flow.header.uploadIcon')}
									<input
										class="sr-only"
										type="file"
										accept="image/png,image/jpeg,image/webp,image/gif"
										onchange={(event) => onUpload(event, 'icon')}
									/>
								</label>
								{#if appearance?.icon}
									<button
										type="button"
										class="rounded-control px-2 py-1 text-meta text-fg-muted hover:bg-surface hover:text-fg"
										onclick={() => save(withAppearance({ icon: null }))}
									>
										{$t('flow.header.removeIcon')}
									</button>
								{/if}
							</div>
						</div>
					{/if}
				</div>
				<div class="relative">
					<button
						type="button"
						class="appearance-action text-label text-fg-muted hover:text-fg"
						data-testid="flow-add-cover"
						aria-expanded={menu === 'cover'}
						onclick={() => (menu = menu === 'cover' ? null : 'cover')}
					>
						{cover ? $t('flow.header.changeCover') : $t('flow.header.addCover')}
					</button>
					{#if menu === 'cover'}
						<div
							class="absolute z-20 mt-1 w-80 max-w-[calc(100vw-2rem)] rounded-float border border-overlay-line bg-overlay p-3 shadow-overlay"
						>
							<p class="mb-2 text-meta text-fg-muted">{$t('flow.header.gallery')}</p>
							<div class="grid grid-cols-3 gap-2">
								{#each COVER_GALLERIES as entry (entry.id)}
									<button
										type="button"
										class="h-12 rounded"
										style:background={entry.background}
										aria-label={$t('flow.header.gallery')}
										onclick={() =>
											save(
												withAppearance({
													cover: { kind: 'gallery', gallery_id: entry.id, position: 0.5 }
												})
											)}
									></button>
								{/each}
							</div>
							<div
								class="mt-2.5 flex flex-wrap items-center justify-between gap-2 border-t border-line pt-2.5"
							>
								<label
									class="inline-flex cursor-pointer items-center justify-center rounded-control border border-input bg-raised px-2.5 py-1.5 text-meta font-medium text-fg hover:bg-surface"
								>
									{$t('flow.header.uploadCover')}
									<input
										class="sr-only"
										type="file"
										accept="image/png,image/jpeg,image/webp,image/gif"
										onchange={(event) => onUpload(event, 'cover')}
									/>
								</label>
								{#if cover}
									<button
										type="button"
										class="rounded-control px-2 py-1 text-meta text-fg-muted hover:bg-surface hover:text-fg"
										onclick={() => save(withAppearance({ cover: null }))}
									>
										{$t('flow.header.removeCover')}
									</button>
								{/if}
							</div>
						</div>
					{/if}
				</div>
			</div>
		{/if}
		{#if failureKey}
			<p class="mt-2 text-support text-danger" role="alert">{$t(failureKey)}</p>
		{/if}
	</div>
</header>

<style>
	/* Rest and pointer focus draw nothing. Chromium matches :focus-visible on a textarea click, so
	   the pointer flag suppresses that ring; Tab still gets the token ring, outside the text. */
	.page-title,
	.page-title:focus,
	.page-title[data-pointer-focus='true']:focus,
	.page-title[data-pointer-focus='true']:focus-visible {
		outline: none;
		border: none;
		box-shadow: none;
	}
	.page-title:focus-visible {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: 2px;
	}
	@media (hover: hover) and (pointer: fine) {
		.appearance-action {
			opacity: 0;
		}
		@media (prefers-reduced-motion: no-preference) {
			.appearance-action {
				transition: opacity var(--rf-duration-fast) var(--rf-ease-standard);
			}
		}
		.flow-page-header:hover .appearance-action,
		.flow-page-header:focus-within .appearance-action {
			opacity: 1;
		}
	}
	@media (prefers-reduced-motion: reduce) {
		.appearance-action {
			transition: none;
		}
	}
</style>
