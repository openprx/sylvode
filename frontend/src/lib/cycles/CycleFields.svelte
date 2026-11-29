<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	let {
		name = $bindable(''),
		start = $bindable(''),
		end = $bindable(''),
		nameError,
		onnameinput,
		disabled = false
	}: {
		name: string;
		start: string;
		end: string;
		nameError?: string;
		onnameinput?: () => void;
		disabled?: boolean;
	} = $props();
</script>

<fieldset {disabled} class="grid gap-3">
	<TextField
		label={$t('cycles.name')}
		required
		bind:value={name}
		error={nameError}
		oninput={onnameinput}
	/>
	<div class="grid grid-cols-2 gap-3">
		<TextField label={$t('cycles.startDate')} type="date" required bind:value={start} />
		<TextField label={$t('cycles.endDate')} type="date" required min={start} bind:value={end} />
	</div>
</fieldset>
