<svelte:options runes />

<script lang="ts">
	import {
		DEFAULT_LOCALE,
		SUPPORTED_LOCALES,
		getLocaleMeta,
		normalizeLocale,
		setLocale,
		type SupportedLocale
	} from '#lib/i18n/index.js';
	import Check from '@lucide/svelte/icons/check';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import Globe from '@lucide/svelte/icons/globe';
	import { locale, t } from 'svelte-i18n';

	interface Props {
		variant?: 'compact' | 'field';
		id?: string;
		ariaLabel?: string;
	}

	let { variant = 'compact', id, ariaLabel }: Props = $props();

	let open = $state(false);
	let rootEl: HTMLDivElement | null = $state(null);

	const activeCode = $derived<SupportedLocale>(normalizeLocale($locale, DEFAULT_LOCALE));
	const activeMeta = $derived(getLocaleMeta(activeCode) ?? SUPPORTED_LOCALES[0]);
	const labelText = $derived(ariaLabel ?? $t('uxGuardrails.auth.switchLanguage'));

	function choose(code: SupportedLocale) {
		setLocale(code);
		open = false;
	}

	function handleKeydown(event: KeyboardEvent) {
		if (event.key === 'Escape' && open) {
			open = false;
		}
	}

	function handleWindowClick(event: MouseEvent) {
		if (!open || !rootEl) return;
		const target = event.target as Node | null;
		if (target && !rootEl.contains(target)) {
			open = false;
		}
	}
</script>

<svelte:window onclick={handleWindowClick} onkeydown={handleKeydown} />

<div class="relative inline-block {variant === 'field' ? 'w-full' : ''}" bind:this={rootEl}>
	<button
		{id}
		type="button"
		class={variant === 'field'
			? 'flex w-full items-center justify-between gap-2 rounded-control border border-input bg-field px-3 py-2 text-label text-fg hover:bg-surface'
			: 'inline-flex items-center gap-1.5 rounded-full border border-line bg-raised px-3 py-1.5 text-meta font-medium text-fg hover:bg-surface motion-safe:transition-colors'}
		aria-haspopup="listbox"
		aria-expanded={open}
		aria-label={labelText}
		data-testid="locale-switcher-trigger"
		onclick={() => (open = !open)}
	>
		<span class="inline-flex min-w-0 items-center gap-1.5">
			<Globe size={15} class="shrink-0 text-fg-muted" aria-hidden="true" />
			<span class="truncate">{activeMeta.nativeName}</span>
			{#if activeMeta.dir === 'rtl'}
				<span
					class="inline-flex shrink-0 items-center rounded-full border border-line bg-surface px-1.5 py-0.5 text-meta font-medium text-fg-muted"
				>
					RTL
				</span>
			{/if}
		</span>
		<ChevronDown
			size={14}
			class="shrink-0 text-fg-muted motion-safe:transition-transform {open ? 'rotate-180' : ''}"
			aria-hidden="true"
		/>
	</button>

	{#if open}
		<div
			role="listbox"
			aria-label={labelText}
			data-testid="locale-switcher-menu"
			class="absolute end-0 z-50 mt-1.5 max-h-72 overflow-y-auto rounded-card border border-line bg-raised p-1 {variant ===
			'field'
				? 'w-full'
				: 'w-60'}"
		>
			{#each SUPPORTED_LOCALES as item (item.code)}
				{@const selected = item.code === activeCode}
				<button
					type="button"
					role="option"
					aria-selected={selected}
					data-locale-choice={item.code}
					class="flex w-full items-center justify-between gap-2 rounded-control px-2.5 py-1.5 text-start text-support motion-safe:transition-colors {selected
						? 'bg-selected font-medium text-fg'
						: 'text-fg hover:bg-surface'}"
					onclick={() => choose(item.code)}
				>
					<span class="flex min-w-0 items-center gap-2">
						<span class="truncate">{item.nativeName}</span>
						{#if item.dir === 'rtl'}
							<span
								class="inline-flex shrink-0 items-center rounded-full border border-line bg-surface px-1.5 py-0.5 text-meta font-medium text-fg-muted"
							>
								RTL
							</span>
						{/if}
					</span>
					{#if selected}
						<Check size={14} class="shrink-0 text-fg" aria-hidden="true" />
					{/if}
				</button>
			{/each}
		</div>
	{/if}
</div>
