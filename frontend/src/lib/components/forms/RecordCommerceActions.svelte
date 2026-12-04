<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import Button from '#lib/ui/button/Button.svelte';
	import {
		formsApi,
		type FormRecord,
		type FormField,
		type FormPermissions
	} from '#lib/api/forms.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import {
		config,
		rows,
		strings,
		transitionAvailability,
		type CommerceCapabilities
	} from '#lib/forms/commerce.js';
	import { transitionDisplayLabel } from '#lib/forms/ux-helpers.js';
	import { fieldHiddenByCondition, fieldReadOnlyByCondition } from '#lib/forms/field-conditions.js';
	let {
		record,
		fields,
		caps,
		permissions,
		onchanged
	}: {
		record: FormRecord;
		fields: FormField[];
		caps: CommerceCapabilities;
		permissions: FormPermissions | null;
		onchanged: (updated?: FormRecord) => void | Promise<void>;
	} = $props();
	let pending = $state('');
	let refusal = $state('');
	const effective = $derived(permissions?.effective);
	const writable = $derived(
		fields.filter(
			(f) =>
				effective?.actions['record.update'] &&
				(effective.record_scope !== 'owned' || record.owned_by_me) &&
				effective.fields?.[f.key]?.read !== false &&
				effective.fields?.[f.key]?.write !== false &&
				!fieldHiddenByCondition(f, record.values) &&
				!fieldReadOnlyByCondition(f, record.values)
		)
	);
	async function run(key: string, payment: boolean) {
		if (pending) return;
		const id = record.id;
		pending = key;
		refusal = '';
		try {
			const transition = payment ? null : await formsApi.transitionRecord(id, key);
			const result = transition ?? (await formsApi.startPayment(id, key));
			if (id !== record.id) return;
			if (result.code !== 0) {
				refusal =
					result.error_code === 'transition_not_allowed'
						? $t('forms.commerce.transitionRefused')
						: result.error_code === 'counter_bound'
							? $t('lowcode.forms.errors.counter_bound')
							: describeResult(result);
				return;
			}
			await onchanged(transition?.data ?? undefined);
		} finally {
			pending = '';
		}
	}
</script>

{#each writable as field (field.key)}
	{#if field.type === 'single_select' && caps.transitions}
		{#each rows(field.extra?.transitions).filter((row) => strings(row.from).includes(String(record.values[field.key])) && strings(row.actors).some((a) => a !== 'system')) as row (row.key)}
			{@const key = String(row.key)}
			{@const { allowed, missing } = transitionAvailability(
				row,
				fields,
				record.values,
				effective?.role,
				!!record.owned_by_me,
				(k) => effective?.fields[k]?.read !== false
			)}
			<div class="my-2 flex flex-wrap items-center gap-2">
				<Button
					size="sm"
					variant="secondary"
					disabled={!!pending || !allowed || missing.length > 0}
					loading={pending === key}
					data-transition-key={key}
					onclick={() => run(key, false)}>{transitionDisplayLabel(row)}</Button
				>
				{#if !allowed}<span class="text-meta text-fg-muted"
						>{$t('forms.commerce.actorRequired')}</span
					>
				{:else if missing.length}<span class="text-meta text-fg-muted"
						>{$t('forms.commerce.requiresValues', {
							values: {
								fields: missing.map((k) => fields.find((f) => f.key === k)?.label || k).join(', ')
							}
						})}</span
					>{/if}
			</div>
		{/each}
	{:else if field.type === 'payment' && record.owned_by_me && caps.payment && caps.paymentStart && (!config(record.values[field.key]).status || config(record.values[field.key]).status === 'none')}
		<Button
			size="sm"
			variant="secondary"
			disabled={!!pending}
			loading={pending === field.key}
			onclick={() => run(field.key, true)}
			>{$t('forms.commerce.startPayment', { values: { field: field.label || field.key } })}</Button
		>
	{/if}
{/each}
{#if refusal}<p role="alert" class="text-support text-danger">{refusal}</p>{/if}
