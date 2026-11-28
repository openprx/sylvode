<svelte:options runes />

<script lang="ts">
	/**
	 * The messages under one record editor field: the server's refusal of the last save
	 * (`validation_failed`) and the live rule hints of the draft, both rendered by code.
	 */
	import { locale, t } from 'svelte-i18n';
	import type { FormField } from '#lib/api/forms.js';
	import { errorMessage, type ErrorCode } from '#lib/forms/field-errors.js';
	import { uid } from '#lib/ui/foundations/ids.js';

	interface Props {
		field: FormField;
		errors?: ErrorCode[];
		hints?: ErrorCode[];
	}

	let { field, errors = [], hints = [] }: Props = $props();

	const listId = uid('field-errors');
	let list = $state<HTMLUListElement | null>(null);

	// The control this list belongs to is the first one in the same field wrapper: mark it invalid
	// and describe it by the list, so a screen reader and `focusFirstInvalid` find the problem.
	$effect(() => {
		const control = list?.parentElement?.querySelector<HTMLElement>(
			'input:not([type="hidden"]), select, textarea, [role="combobox"], [contenteditable="true"]'
		);
		if (!control) return;
		const described = control.getAttribute('aria-describedby');
		control.setAttribute('aria-invalid', 'true');
		control.setAttribute('aria-describedby', described ? `${described} ${listId}` : listId);
		return () => {
			control.removeAttribute('aria-invalid');
			if (described) control.setAttribute('aria-describedby', described);
			else control.removeAttribute('aria-describedby');
		};
	});

	const lang = $derived($locale === 'en' ? 'en' : 'zh');
	const errorCodes = $derived(new Set(errors.map((error) => `${error.code}:${error.rule ?? ''}`)));
	const extraHints = $derived(
		hints.filter((hint) => !errorCodes.has(`${hint.code}:${hint.rule ?? ''}`))
	);
</script>

{#if errors.length > 0}
	<ul
		id={listId}
		bind:this={list}
		class="space-y-0.5 text-meta text-danger"
		role="alert"
		data-field-errors={field.key}
	>
		{#each errors as error, index (index)}
			<li data-field-error-code={error.code}>{errorMessage(field, error, $t, lang)}</li>
		{/each}
	</ul>
{/if}
{#if extraHints.length > 0}
	<ul class="space-y-0.5 text-meta text-warning" aria-live="polite" data-field-hints={field.key}>
		{#each extraHints as hint, index (index)}
			<li data-field-hint-code={hint.code}>{errorMessage(field, hint, $t, lang)}</li>
		{/each}
	</ul>
{/if}
