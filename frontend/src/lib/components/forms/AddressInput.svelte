<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import { addressParts, config, withOption } from '#lib/forms/commerce.js';
	import type { FormField } from '#lib/api/forms.js';
	let {
		field,
		value,
		disabled,
		onchange
	}: {
		field: FormField;
		value: unknown;
		disabled: boolean;
		onchange: (v: Record<string, unknown>) => void;
	} = $props();
	const address = $derived(config(value));
	const required = $derived(config(config(field.extra?.address).required));
</script>

<div class="grid gap-2 sm:grid-cols-2">
	{#each addressParts as part (part)}
		<TextField
			{disabled}
			type={part === 'phone' ? 'tel' : 'text'}
			required={required[part] === true}
			label={$t('forms.commerce.' + part)}
			value={String(address[part] ?? '')}
			oninput={(e) => onchange(withOption(address, part, e.currentTarget.value))}
		/>
	{/each}
</div>
