<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { formsApi, type FormField, type FormRelationTarget } from '#lib/api/forms.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { rows, strings } from '#lib/forms/commerce.js';
	import Button from '#lib/ui/button/Button.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	let {
		formId,
		field,
		value,
		stored,
		disabled,
		onchange
	}: {
		formId: string;
		field: FormField;
		value: unknown;
		stored: unknown;
		disabled: boolean;
		onchange: (v: string | string[]) => void;
	} = $props();
	let inputValue = $state('');
	let query = $state('');
	let page = $state(1);
	let debounceTimer: ReturnType<typeof setTimeout> | null = null;
	let results = $state<FormRelationTarget[]>([]);
	let total = $state(0);
	let busy = $state(false);
	let error = $state('');
	const multiple = $derived(field.relation?.cardinality === 'many');
	const selected = $derived(
		multiple ? strings(value) : typeof value === 'string' && value ? [value] : []
	);
	let labels = $state<Record<string, string>>({});
	const saved = $derived(
		Object.fromEntries(
			rows(Array.isArray(stored) ? stored : [stored]).map((item) => [
				String(item.id),
				String(item.title ?? item.id)
			])
		)
	);
	$effect(() => {
		const params = { field_key: field.key, q: query, page, per_page: 25 };
		let active = true;
		busy = true;
		error = '';
		void formsApi.listRelationTargets(formId, params).then((response) => {
			if (!active) return;
			busy = false;
			results = response.data?.items ?? [];
			total = response.data?.total ?? 0;
			if (response.code !== 0) error = describeResult(response);
		});
		return () => {
			active = false;
		};
	});
	$effect(() => {
		return () => {
			if (debounceTimer) clearTimeout(debounceTimer);
		};
	});
	function handleSearchInput(next: string) {
		inputValue = next;
		if (debounceTimer) clearTimeout(debounceTimer);
		debounceTimer = setTimeout(() => {
			query = next;
			page = 1;
		}, 200);
	}
	function choose(id: string) {
		const item = results.find((r) => r.record_id === id);
		if (item) labels = { ...labels, [id]: item.display || item.title };
		onchange(
			multiple ? (selected.includes(id) ? selected.filter((k) => k !== id) : [...selected, id]) : id
		);
	}
</script>

<div class="space-y-2">
	<TextField
		type="search"
		label={$t('forms.commerce.findTarget')}
		value={inputValue}
		{disabled}
		oninput={(e) => handleSearchInput(e.currentTarget.value)}
	/>
	{#if multiple}
		{#each selected as id (id)}
			<label class="flex items-center gap-2 text-support"
				><input type="checkbox" checked {disabled} onchange={() => choose(id)} />{labels[id] ||
					saved[id] ||
					id}</label
			>
		{/each}
		{#if !busy}
			{#each results.filter((r) => !selected.includes(r.record_id)) as item (item.record_id)}
				<label class="flex items-center gap-2 text-support"
					><input
						type="checkbox"
						disabled={disabled || selected.length >= 200}
						onchange={() => choose(item.record_id)}
					/>{item.display || item.title}</label
				>
			{/each}
		{/if}
	{:else}
		<select
			aria-label={field.label || field.key}
			class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			disabled={busy || disabled}
			value={selected[0] ?? ''}
			onchange={(e) => choose(e.currentTarget.value)}
		>
			<option value="">{$t('forms.selectRelationTarget')}</option>
			{#if selected[0] && !results.some((r) => r.record_id === selected[0])}<option
					value={selected[0]}>{labels[selected[0]] || saved[selected[0]] || selected[0]}</option
				>{/if}
			{#each results as item (item.record_id)}<option value={item.record_id}
					>{item.display || item.title}</option
				>{/each}
		</select>
	{/if}
	{#if busy}<p role="status" class="text-meta text-fg-muted">
			{$t('forms.loadingRelationTargets')}
		</p>{:else if error}<p role="alert" class="text-meta text-danger">
			{error}
		</p>{:else if results.length === 0}<p class="text-meta text-fg-muted">
			{$t('forms.commerce.noTargets')}
		</p>{/if}
	{#if page > 1 || page * 25 < total}
		<div class="flex gap-2">
			<Button size="sm" variant="secondary" disabled={busy || page === 1} onclick={() => page--}
				>{$t('forms.commerce.previous')}</Button
			>
			<Button
				size="sm"
				variant="secondary"
				disabled={busy || page * 25 >= total}
				onclick={() => page++}>{$t('forms.commerce.next')}</Button
			>
		</div>
	{/if}
</div>
