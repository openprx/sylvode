<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import type { UniversalForm } from '#lib/api/forms.js';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import ConfigRows from './ConfigRows.svelte';
	import {
		addressParts,
		config,
		rows,
		strings,
		withOption,
		type Config,
		type CommerceCapabilities
	} from '#lib/forms/commerce.js';
	import { parseFields, parseOptionsText } from '#lib/forms/designer-schema.js';
	import { fieldLabel } from '#lib/forms/field-options.js';
	import type { FieldDraft } from '#lib/forms/page-types.js';

	let {
		field,
		caps,
		forms = [],
		fields = [],
		selectOptions,
		update
	}: {
		field: FieldDraft;
		caps: CommerceCapabilities;
		forms?: UniversalForm[];
		fields?: FieldDraft[];
		selectOptions?: string[];
		update: (patch: Partial<FieldDraft>) => void;
	} = $props();

	const relation = $derived(config(field.extra.relation));
	const reverse = $derived(config(relation.reverse));
	const claim = $derived(config(relation.claim));
	const lookup = $derived(config(field.extra.lookup));
	const owner = $derived.by(() => {
		try {
			return config(JSON.parse(field.ownerCanText ?? '{"read":true}'));
		} catch {
			return null;
		}
	});
	const resolvedSelectOptions = $derived(selectOptions ?? parseOptionsText(field.optionsText));
	const relationFields = $derived(
		fields.filter((item) => item.type === 'relation' && item.key.trim())
	);
	const lookupTargetFields = $derived.by(() => {
		const viaKey = String(lookup.via ?? '').trim();
		if (!viaKey) return [];
		const viaField = relationFields.find((item) => item.key.trim() === viaKey);
		const targetFormKey = viaField?.relationFormKey?.trim();
		if (!targetFormKey) return [];
		const targetForm = forms.find((item) => item.key === targetFormKey);
		return targetForm ? parseFields(targetForm.schema) : [];
	});
	const amountFields = $derived(
		fields.filter(
			(item) =>
				['amount', 'number', 'integer', 'formula', 'computed'].includes(item.type) &&
				item.key.trim()
		)
	);

	function ownerRight(key: string, v: unknown) {
		update({ ownerCanText: JSON.stringify(withOption(owner ?? {}, key, v), null, 2) });
	}
	const counter = $derived(config(field.extra.counter));
	const payment = $derived(config(field.extra.payment));
	const required = $derived(config(config(field.extra.address).required));
	function extra(key: string, value: unknown) {
		update({ extra: withOption(field.extra, key, value) });
	}
	function rel(key: string, value: unknown) {
		extra('relation', withOption(relation, key, value));
	}
	function nested(key: string, obj: Config, part: string, value: unknown) {
		extra(key, withOption(obj, part, value));
	}
	const options = (values: string[]) =>
		values.map((value) => ({ value, label: $t('forms.commerce.' + value) }));
</script>

{#snippet text(key: string, value: unknown, change: (v: string) => void)}
	<TextField
		label={$t('forms.commerce.' + key)}
		value={String(value ?? '')}
		oninput={(e) => change(e.currentTarget.value)}
	/>
{/snippet}
{#snippet numberInput(key: string, value: unknown, change: (v: number | undefined) => void)}
	<TextField
		type="number"
		step="1"
		label={$t('forms.commerce.' + key)}
		value={value === undefined ? '' : String(value)}
		oninput={(e) =>
			change(e.currentTarget.value === '' ? undefined : e.currentTarget.valueAsNumber)}
	/>
{/snippet}
{#snippet toggle(key: string, value: boolean, change: (v: boolean) => void)}
	<label class="flex items-center gap-2 text-support text-fg"
		><input
			class="accent-primary"
			type="checkbox"
			checked={value}
			onchange={(e) => change(e.currentTarget.checked)}
		/>{$t('forms.commerce.' + key)}</label
	>
{/snippet}

{#if field.type === 'relation' && field.relationType !== 'parent_child'}
	<Select
		label={$t('forms.commerce.cardinality')}
		value={String(relation.cardinality ?? 'one')}
		options={options(['one', 'many']).map((opt) => ({
			...opt,
			disabled: opt.value === 'many' && !!relation.claim
		}))}
		onchange={(v) => v && rel('cardinality', v)}
	/>
	{@render toggle('reverse', !!relation.reverse, (v) =>
		extra(
			'relation',
			v
				? { ...relation, reverse: { key: '', display: 'list' } }
				: withOption(withOption(relation, 'reverse', undefined), 'claim', undefined)
		)
	)}
	{#if relation.reverse}
		{@render text('reverseKey', reverse.key, (v) => rel('reverse', { ...reverse, key: v }))}
		{@render text('label', reverse.label, (v) => rel('reverse', withOption(reverse, 'label', v)))}
		<Select
			label={$t('forms.commerce.display')}
			value={String(reverse.display ?? 'list')}
			options={options(['list', 'table', 'timeline'])}
			onchange={(v) => v && rel('reverse', { ...reverse, display: v })}
		/>
		{@const sort = config(reverse.sort)}
		{@render text(
			'sort',
			typeof reverse.sort === 'string'
				? reverse.sort
				: sort.field
					? [sort.field, sort.direction].filter(Boolean).join(':')
					: '',
			(v) => rel('reverse', withOption(reverse, 'sort', v))
		)}
		{#if reverse.display === 'timeline'}
			{#each ['time_field', 'title_field', 'body_field'] as key (key)}
				{@render text(key, reverse[key], (v) => rel('reverse', withOption(reverse, key, v)))}
			{/each}
		{/if}
		{#if relation.cardinality !== 'many'}
			{@render toggle('claim', !!relation.claim, (v) =>
				rel('claim', v ? { form_key: '', match: '', scope: 'own', min: 1, max: 100 } : undefined)
			)}
		{/if}
		{#if relation.claim}
			{#if forms.length > 0}
				<label class="space-y-1">
					<span class="block text-meta font-medium text-fg-muted"
						>{$t('forms.commerce.claimForm')}</span
					>
					<select
						class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
						value={String(claim.form_key ?? '')}
						onchange={(e) => rel('claim', { ...claim, form_key: e.currentTarget.value })}
					>
						<option value="">{$t('forms.ux.selectTargetForm')}</option>
						{#each forms as item (item.id)}
							<option value={item.key}>{item.name}</option>
						{/each}
					</select>
				</label>
			{:else}
				{@render text('claimForm', claim.form_key, (v) => rel('claim', { ...claim, form_key: v }))}
			{/if}
			{@render text('match', claim.match, (v) => rel('claim', { ...claim, match: v }))}
			<div class="grid grid-cols-2 gap-2">
				{#each ['min', 'max'] as key (key)}
					{@render numberInput(key, claim[key], (v) => rel('claim', withOption(claim, key, v)))}
				{/each}
			</div>
		{/if}
	{/if}
	{#if caps.transitions}
		<details
			class="rounded-card border border-line bg-raised p-2.5"
			open={rows(field.extra.effects).length > 0}
		>
			<summary class="cursor-pointer text-meta font-semibold text-fg-muted">
				{$t('forms.commerce.effects')}
			</summary>
			<div class="mt-2">
				<ConfigRows
					kind="effects"
					items={rows(field.extra.effects)}
					{fields}
					onchange={(v) => extra('effects', v.length ? v : undefined)}
				/>
			</div>
		</details>
	{/if}
{:else if field.type === 'owner'}
	{@render text('inherit', field.ownerInherit, (v) => update({ ownerInherit: v }))}
	{#if owner}
		{@render toggle('read', owner.read === true, (v) => ownerRight('read', v))}
		{#each ['update', 'delete'] as key (key)}
			{@render text(key, owner[key], (v) =>
				ownerRight(key, v === 'true' ? true : v === 'false' ? false : v)
			)}
		{/each}
		<TextField
			label={$t('forms.commerce.ownerTransitions')}
			value={strings(owner.transitions).join(', ')}
			onchange={(e) =>
				ownerRight(
					'transitions',
					e.currentTarget.value
						.split(',')
						.map((v) => v.trim())
						.filter(Boolean)
				)}
		/>
	{:else}
		<TextField
			label={$t('forms.ownerCan')}
			value={field.ownerCanText ?? ''}
			oninput={(e) => update({ ownerCanText: e.currentTarget.value })}
		/>
	{/if}
{:else if field.type === 'lookup'}
	{#if relationFields.length > 0}
		<label class="space-y-1">
			<span class="block text-meta font-medium text-fg-muted">{$t('forms.commerce.via')}</span>
			<select
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				value={String(lookup.via ?? '')}
				onchange={(e) =>
					nested('lookup', { mode: 'live', ...lookup }, 'via', e.currentTarget.value)}
			>
				<option value="">{$t('forms.ux.selectFieldPlaceholder')}</option>
				{#each relationFields as item (item.key)}
					<option value={item.key}>{item.label || item.key}</option>
				{/each}
				{#if lookup.via && !relationFields.some((item) => item.key === String(lookup.via))}
					<option value={String(lookup.via)}>{String(lookup.via)}</option>
				{/if}
			</select>
		</label>
	{:else}
		{@render text('via', lookup.via, (v) =>
			nested('lookup', { mode: 'live', ...lookup }, 'via', v)
		)}
	{/if}

	{#if lookupTargetFields.length > 0}
		<label class="space-y-1">
			<span class="block text-meta font-medium text-fg-muted">{$t('forms.commerce.field')}</span>
			<select
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				value={String(lookup.field ?? '')}
				onchange={(e) =>
					nested('lookup', { mode: 'live', ...lookup }, 'field', e.currentTarget.value)}
			>
				<option value="">{$t('forms.ux.selectFieldPlaceholder')}</option>
				{#each lookupTargetFields as item (item.key)}
					<option value={item.key}>{fieldLabel(item)}</option>
				{/each}
				{#if lookup.field && !lookupTargetFields.some((item) => item.key === String(lookup.field))}
					<option value={String(lookup.field)}>{String(lookup.field)}</option>
				{/if}
			</select>
		</label>
	{:else}
		{@render text('field', lookup.field, (v) =>
			nested('lookup', { mode: 'live', ...lookup }, 'field', v)
		)}
	{/if}
	<Select
		label={$t('forms.commerce.mode')}
		options={options(['live', 'snapshot'])}
		value={String(lookup.mode ?? 'live')}
		onchange={(v) => {
			if (v === 'snapshot') extra('lookup', { ...lookup, mode: v, snapshot_on: 'link' });
			else if (v) extra('lookup', { via: lookup.via, field: lookup.field, mode: v });
		}}
	/>
	{#if lookup.mode === 'snapshot'}
		<Select
			label={$t('forms.commerce.snapshot_on')}
			options={options(['create', 'link'])}
			value={String(lookup.snapshot_on ?? 'link')}
			onchange={(v) =>
				v &&
				extra('lookup', {
					...withOption(lookup, 'link_via', v === 'link' ? lookup.link_via : undefined),
					snapshot_on: v
				})}
		/>
		{#if lookup.snapshot_on === 'link'}
			{@render text('link_via', lookup.link_via, (v) => nested('lookup', lookup, 'link_via', v))}
		{/if}
	{/if}
{:else if field.type === 'integer' && caps.transitions}
	{@render toggle('counter', !!field.extra.counter, (v) => extra('counter', v ? {} : undefined))}
	{#if field.extra.counter}
		<div class="grid grid-cols-2 gap-2">
			{#each ['min', 'max'] as key (key)}
				{@render numberInput(key, counter[key], (v) => nested('counter', counter, key, v))}
			{/each}
		</div>
	{/if}
{:else if field.type === 'single_select' && caps.transitions}
	<details
		class="rounded-card border border-line bg-raised p-2.5"
		open={rows(field.extra.transitions).length > 0}
	>
		<summary class="cursor-pointer text-meta font-semibold text-fg-muted">
			{$t('forms.commerce.transitions')}
		</summary>
		<div class="mt-2 space-y-3">
			<ConfigRows
				kind="transitions"
				items={rows(field.extra.transitions)}
				selectOptions={resolvedSelectOptions}
				{fields}
				onchange={(v) =>
					update({
						extra: v.length
							? { ...field.extra, transitions: v }
							: withOption(withOption(field.extra, 'transitions', undefined), 'initial', undefined)
					})}
			/>
			{#if rows(field.extra.transitions).length}
				{#if resolvedSelectOptions.length > 0}
					<label class="block space-y-1">
						<span class="block text-meta font-medium text-fg-muted"
							>{$t('forms.commerce.initial')}</span
						>
						<select
							class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
							value={String(field.extra.initial ?? '')}
							onchange={(e) => extra('initial', e.currentTarget.value)}
						>
							<option value="">{$t('forms.ux.selectStatePlaceholder')}</option>
							{#each resolvedSelectOptions as opt (opt)}
								<option value={opt}>{opt}</option>
							{/each}
							{#if field.extra.initial && !resolvedSelectOptions.includes(String(field.extra.initial))}
								<option value={String(field.extra.initial)}>{String(field.extra.initial)}</option>
							{/if}
						</select>
					</label>
				{:else}
					{@render text('initial', field.extra.initial, (v) => extra('initial', v))}
				{/if}
			{/if}
		</div>
	</details>
{:else if field.type === 'payment' && caps.payment}
	<Select
		label={$t('forms.commerce.provider')}
		options={[{ value: 'mock', label: $t('forms.commerce.mock') }]}
		value="mock"
		onchange={() => nested('payment', payment, 'provider', 'mock')}
	/>
	{#if amountFields.length > 0}
		<label class="space-y-1">
			<span class="block text-meta font-medium text-fg-muted">{$t('forms.commerce.amount')}</span>
			<select
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				value={String(payment.amount ?? '')}
				onchange={(e) =>
					nested('payment', { provider: 'mock', ...payment }, 'amount', e.currentTarget.value)}
			>
				<option value="">{$t('forms.ux.selectFieldPlaceholder')}</option>
				{#each amountFields as item (item.key)}
					<option value={item.key}>{item.label || item.key}</option>
				{/each}
				{#if payment.amount && !amountFields.some((item) => item.key === String(payment.amount))}
					<option value={String(payment.amount)}>{String(payment.amount)}</option>
				{/if}
			</select>
		</label>
	{:else}
		{@render text('amount', payment.amount, (v) =>
			nested('payment', { provider: 'mock', ...payment }, 'amount', v)
		)}
	{/if}
	{#each ['on_success', 'on_failure', 'expires'] as key (key)}
		{@render text(key, payment[key], (v) =>
			nested('payment', { provider: 'mock', ...payment }, key, v)
		)}
	{/each}
{:else if field.type === 'image' && caps.gallery}
	{@render toggle('gallery', field.extra.multiple === true, (v) => extra('multiple', v))}
{:else if field.type === 'address' && caps.address}
	<fieldset class="grid grid-cols-2 gap-2">
		<legend class="mb-2 text-support font-medium">{$t('forms.commerce.requiredParts')}</legend>
		{#each addressParts as part (part)}
			{@render toggle(part, required[part] === true, (v) =>
				nested('address', config(field.extra.address), 'required', { ...required, [part]: v })
			)}
		{/each}
	</fieldset>
{/if}
