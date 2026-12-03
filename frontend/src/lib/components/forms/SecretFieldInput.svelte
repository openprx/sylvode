<svelte:options runes />

<script lang="ts">
	/**
	 * Write-only editor of one secret field. The stored value is never loaded, so the input starts
	 * empty and an untouched field leaves the secret as it is. Typing sets or replaces it, Clear
	 * (after a confirmation) deletes it on save. The draft goes up through `onchange`; this
	 * component keeps nothing but whether the typed text is shown.
	 */
	import { Eye, EyeOff, Lock } from '@lucide/svelte';
	import { t } from 'svelte-i18n';
	import type { FormField, FormSecretMarker } from '#lib/api/forms.js';
	import { fieldInputHints } from '#lib/forms/field-rules.js';
	import { formatDate } from '#lib/forms/record-format.js';
	import {
		SECRET_CLEAR_DRAFT,
		SECRET_MAX_BYTES,
		isSecretClearDraft,
		secretState
	} from '#lib/forms/secret.js';
	import Button from '#lib/ui/button/Button.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';

	interface Props {
		field: FormField;
		/** `''` untouched, a string typed, or the clear marker (`SECRET_CLEAR_DRAFT`). */
		draft: unknown;
		/** The record's marker for this field; absent while creating. */
		marker?: FormSecretMarker | null;
		/** Display name of the person who last changed the value, when known. */
		changedBy?: string;
		disabled?: boolean;
		onchange: (draft: unknown) => void;
	}

	let { field, draft, marker = null, changedBy = '', disabled = false, onchange }: Props = $props();

	let shown = $state(false);

	const label = $derived(field.label?.trim() || field.key.replaceAll('_', ' '));
	const status = $derived(secretState(marker));
	const clearing = $derived(isSecretClearDraft(draft));
	const typed = $derived(typeof draft === 'string' ? draft : '');
	const maxlength = $derived(fieldInputHints(field).maxlength ?? SECRET_MAX_BYTES);
	const tooLong = $derived(new TextEncoder().encode(typed).length > SECRET_MAX_BYTES);
	const stateLine = $derived.by(() => {
		if (status === 'unset') return $t('lowcode.forms.secret.markerUnset');
		if (status === 'unavailable') return $t('lowcode.forms.secret.markerUnavailable');
		const time = marker?.updated_at ? formatDate(marker.updated_at) : '';
		return changedBy
			? $t('lowcode.forms.secret.markerSetBy', { values: { time, who: changedBy } })
			: $t('lowcode.forms.secret.markerSet', { values: { time } });
	});

	async function requestClear() {
		const confirmed = await confirmAction({
			tone: 'destructive',
			title: $t('lowcode.forms.secret.input.clearConfirmTitle', { values: { field: label } }),
			body: $t('lowcode.forms.secret.input.clearConfirmBody'),
			confirmLabel: $t('lowcode.forms.secret.input.clearConfirmAction', {
				values: { field: label }
			})
		});
		if (confirmed) onchange(SECRET_CLEAR_DRAFT);
	}
</script>

<div class="space-y-2" data-secret-field={field.key} data-secret-state={status}>
	<p
		class="inline-flex items-center gap-1.5 text-support {status === 'set'
			? 'text-fg'
			: 'text-fg-muted'}"
		data-secret-marker
	>
		<Lock class="h-3.5 w-3.5 shrink-0" aria-hidden="true" />
		{stateLine}
	</p>

	{#if clearing}
		<div class="flex flex-wrap items-center gap-2" data-secret-pending-clear>
			<span class="text-support text-warning" role="status"
				>{$t('lowcode.forms.secret.input.pendingClear')}</span
			>
			<Button size="sm" variant="secondary" {disabled} onclick={() => onchange('')}>
				{$t('lowcode.forms.secret.input.keep')}
			</Button>
		</div>
	{:else}
		<div class="flex items-center gap-2">
			<input
				type={shown ? 'text' : 'password'}
				class="min-w-0 flex-1 rounded-control border border-input bg-field px-3 py-2 font-mono text-label text-fg"
				value={typed}
				{disabled}
				{maxlength}
				autocomplete="new-password"
				autocapitalize="off"
				autocorrect="off"
				spellcheck="false"
				aria-label={$t('lowcode.forms.secret.input.newValue', { values: { field: label } })}
				aria-invalid={tooLong || undefined}
				data-secret-input={field.key}
				oninput={(event) => onchange(event.currentTarget.value)}
				onblur={() => (shown = false)}
			/>
			<button
				type="button"
				class="inline-flex h-9 w-9 shrink-0 items-center justify-center rounded-control border border-input text-fg-muted hover:bg-surface"
				aria-pressed={shown}
				aria-label={shown
					? $t('lowcode.forms.secret.input.hide')
					: $t('lowcode.forms.secret.input.show')}
				title={shown
					? $t('lowcode.forms.secret.input.hide')
					: $t('lowcode.forms.secret.input.show')}
				{disabled}
				onmousedown={(event) => event.preventDefault()}
				onclick={() => (shown = !shown)}
			>
				{#if shown}
					<EyeOff class="h-4 w-4" aria-hidden="true" />
				{:else}
					<Eye class="h-4 w-4" aria-hidden="true" />
				{/if}
			</button>
			{#if status !== 'unset'}
				<Button size="md" variant="danger-quiet" {disabled} onclick={requestClear}>
					{$t('lowcode.forms.secret.input.clear')}
				</Button>
			{/if}
		</div>
		<p class="text-meta text-fg-muted">
			{#if status === 'unavailable'}
				{$t('lowcode.forms.secret.input.unavailableHint')}
			{:else if status === 'set'}
				{$t('lowcode.forms.secret.input.replaceHint')}
			{/if}
			{$t('lowcode.forms.secret.input.setHint')}
		</p>
		{#if tooLong}
			<p class="text-meta text-danger" role="alert">
				{$t('lowcode.forms.secret.input.tooLong', { values: { max: SECRET_MAX_BYTES } })}
			</p>
		{/if}
	{/if}
</div>
