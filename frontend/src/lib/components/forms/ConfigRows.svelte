<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import Button from '#lib/ui/button/Button.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import { strings, withOption, type Config } from '#lib/forms/commerce.js';
	let {
		kind,
		items,
		onchange
	}: {
		kind: 'transitions' | 'effects' | 'unique';
		items: Config[];
		onchange: (next: Config[]) => void;
	} = $props();
	const columns = $derived(
		kind === 'transitions'
			? ['key', 'from', 'to', 'actors', 'requires', 'guard', 'after']
			: kind === 'effects'
				? ['when', 'target_field', 'delta']
				: ['fields', 'on_conflict']
	);
	function update(index: number, key: string, value: unknown) {
		onchange(items.map((row, i) => (i === index ? withOption(row, key, value) : row)));
	}
	function add() {
		const row =
			kind === 'unique'
				? { fields: [], on_conflict: 'refuse' }
				: kind === 'effects'
					? { when: 'link', target_field: '', delta: '' }
					: { key: '', from: [], to: '', actors: [] };
		onchange([...items, row]);
	}
</script>

<fieldset class="min-w-0 space-y-3">
	<legend class="text-support font-semibold text-fg">{$t('forms.commerce.' + kind)}</legend>
	{#each items as row, i (i)}
		<div class="space-y-2 border-b border-line pb-3">
			<div class="grid gap-2 sm:grid-cols-2">
				{#each columns as col (col)}
					{#if col === 'on_conflict'}
						<Select
							label={$t('forms.commerce.on_conflict')}
							value={String(row.on_conflict).startsWith('merge:') ? 'merge' : 'refuse'}
							options={['refuse', 'merge'].map((v) => ({
								value: v,
								label: $t('forms.commerce.' + v)
							}))}
							onchange={(v) => v && update(i, col, v === 'merge' ? 'merge:' : 'refuse')}
						/>
						{#if String(row.on_conflict).startsWith('merge:')}
							<TextField
								label={$t('forms.commerce.mergeField')}
								value={String(row.on_conflict).slice(6)}
								oninput={(e) => update(i, col, 'merge:' + e.currentTarget.value)}
							/>
						{/if}
					{:else if ['fields', 'actors', 'from', 'requires'].includes(col)}
						<TextField
							label={$t('forms.commerce.' + col)}
							value={strings(row[col]).join(', ')}
							onchange={(e) =>
								update(
									i,
									col,
									e.currentTarget.value
										.split(',')
										.map((v) => v.trim())
										.filter(Boolean)
								)}
						/>
					{:else}
						<TextField
							label={$t('forms.commerce.' + col)}
							value={String(row[col] ?? '')}
							oninput={(e) => update(i, col, e.currentTarget.value)}
						/>
					{/if}
				{/each}
			</div>
			<Button
				size="sm"
				variant="secondary"
				onclick={() => onchange(items.filter((_, index) => index !== i))}
				>{$t('forms.commerce.removeRow')}</Button
			>
		</div>
	{/each}
	<Button size="sm" variant="secondary" onclick={add}>{$t('forms.commerce.add.' + kind)}</Button>
</fieldset>
