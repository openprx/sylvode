<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import Button from '#lib/ui/button/Button.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import { strings, withOption, type Config } from '#lib/forms/commerce.js';
	import type { FieldDraft } from '#lib/forms/page-types.js';
	import { uniqueSlugKey } from '#lib/forms/ux-helpers.js';

	let {
		kind,
		items,
		selectOptions = [],
		fields = [],
		onchange
	}: {
		kind: 'transitions' | 'effects' | 'unique';
		items: Config[];
		selectOptions?: string[];
		fields?: FieldDraft[];
		onchange: (next: Config[]) => void;
	} = $props();

	const fieldOptions = $derived(
		fields
			.filter((field) => field.key.trim())
			.map((field) => ({
				value: field.key.trim(),
				label: field.label.trim() || field.key.trim()
			}))
	);

	function update(index: number, key: string, value: unknown) {
		onchange(items.map((row, i) => (i === index ? withOption(row, key, value) : row)));
	}

	function updateMany(index: number, patch: Record<string, unknown>) {
		onchange(
			items.map((row, i) => {
				if (i !== index) return row;
				let next = { ...row };
				for (const [k, v] of Object.entries(patch)) {
					next = withOption(next, k, v);
				}
				return next;
			})
		);
	}

	function toggleArrayItem(index: number, key: string, value: string, checked: boolean) {
		const current = strings(items[index]?.[key]);
		const next = checked
			? Array.from(new Set([...current, value]))
			: current.filter((item) => item !== value);
		update(index, key, next);
	}

	function add() {
		const row =
			kind === 'unique'
				? { fields: [], on_conflict: 'refuse' }
				: kind === 'effects'
					? { when: 'link', target_field: '', delta: '' }
					: { key: '', label: '', from: [], to: '', actors: [] };
		onchange([...items, row]);
	}
</script>

<fieldset class="min-w-0 space-y-3">
	<legend class="text-support font-semibold text-fg">{$t('forms.commerce.' + kind)}</legend>
	{#each items as row, i (i)}
		<div class="space-y-2 border-b border-line pb-3">
			{#if kind === 'transitions'}
				<div class="grid gap-2 sm:grid-cols-2">
					<TextField
						label={$t('forms.ux.transitionButtonLabel')}
						placeholder={$t('forms.ux.transitionButtonLabelPlaceholder')}
						value={String(row.label ?? '')}
						oninput={(e) => {
							const nextLabel = e.currentTarget.value;
							const currentKey = String(row.key ?? '');
							const prevLabel = String(row.label ?? '');
							const siblingKeys = items
								.filter((_, idx) => idx !== i)
								.map((item) => String(item.key ?? ''));
							const prevAuto = prevLabel.trim()
								? uniqueSlugKey(prevLabel, siblingKeys, 'step')
								: '';
							const nextPatch: Record<string, unknown> = { label: nextLabel };
							if (!currentKey || currentKey === prevAuto) {
								nextPatch.key = nextLabel.trim()
									? uniqueSlugKey(nextLabel, siblingKeys, 'step')
									: '';
							}
							updateMany(i, nextPatch);
						}}
					/>

					<TextField
						label={$t('forms.commerce.key')}
						style="font-family: var(--font-mono)"
						value={String(row.key ?? '')}
						oninput={(e) => update(i, 'key', e.currentTarget.value)}
					/>

					{#if selectOptions.length > 0}
						<div class="space-y-1 sm:col-span-2">
							<span class="block text-meta font-medium text-fg-muted"
								>{$t('forms.ux.fromStates')}</span
							>
							<div class="flex flex-wrap gap-2 rounded-control border border-input bg-field p-2">
								{#each selectOptions as opt (opt)}
									<label class="inline-flex items-center gap-1.5 text-meta text-fg">
										<input
											type="checkbox"
											class="h-4 w-4 rounded border-input accent-primary"
											checked={strings(row.from).includes(opt)}
											onchange={(e) => toggleArrayItem(i, 'from', opt, e.currentTarget.checked)}
										/>
										<span>{opt}</span>
									</label>
								{/each}
							</div>
						</div>

						<label class="space-y-1">
							<span class="block text-meta font-medium text-fg-muted"
								>{$t('forms.commerce.to')}</span
							>
							<select
								class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
								value={String(row.to ?? '')}
								onchange={(e) => update(i, 'to', e.currentTarget.value)}
							>
								<option value="">{$t('forms.ux.selectStatePlaceholder')}</option>
								{#each selectOptions as opt (opt)}
									<option value={opt}>{opt}</option>
								{/each}
								{#if row.to && !selectOptions.includes(String(row.to))}
									<option value={String(row.to)}>{String(row.to)}</option>
								{/if}
							</select>
						</label>
					{:else}
						<TextField
							label={$t('forms.commerce.from')}
							value={strings(row.from).join(', ')}
							onchange={(e) =>
								update(
									i,
									'from',
									e.currentTarget.value
										.split(',')
										.map((v) => v.trim())
										.filter(Boolean)
								)}
						/>

						<TextField
							label={$t('forms.commerce.to')}
							value={String(row.to ?? '')}
							oninput={(e) => update(i, 'to', e.currentTarget.value)}
						/>
					{/if}

					<TextField
						label={$t('forms.commerce.actors')}
						value={strings(row.actors).join(', ')}
						onchange={(e) =>
							update(
								i,
								'actors',
								e.currentTarget.value
									.split(',')
									.map((v) => v.trim())
									.filter(Boolean)
							)}
					/>
				</div>

				<details
					class="rounded-control border border-line bg-nav p-2 text-meta"
					open={Boolean(strings(row.requires).length || row.guard || row.after)}
				>
					<summary class="cursor-pointer font-medium text-fg-muted">
						{$t('forms.ux.transitionAdvanced')}
					</summary>
					<div class="mt-2 grid gap-2 sm:grid-cols-2">
						{#if fieldOptions.length > 0}
							<div class="space-y-1 sm:col-span-2">
								<span class="block text-caption font-medium text-fg-muted"
									>{$t('forms.ux.requiredFields')}</span
								>
								<div class="flex flex-wrap gap-2 rounded-control border border-input bg-field p-2">
									{#each fieldOptions as opt (opt.value)}
										<label class="inline-flex items-center gap-1.5 text-meta text-fg">
											<input
												type="checkbox"
												class="h-4 w-4 rounded border-input accent-primary"
												checked={strings(row.requires).includes(opt.value)}
												onchange={(e) =>
													toggleArrayItem(i, 'requires', opt.value, e.currentTarget.checked)}
											/>
											<span>{opt.label}</span>
										</label>
									{/each}
								</div>
							</div>
						{:else}
							<TextField
								label={$t('forms.commerce.requires')}
								value={strings(row.requires).join(', ')}
								onchange={(e) =>
									update(
										i,
										'requires',
										e.currentTarget.value
											.split(',')
											.map((v) => v.trim())
											.filter(Boolean)
									)}
							/>
						{/if}

						<TextField
							label={$t('forms.commerce.guard')}
							style="font-family: var(--font-mono)"
							value={String(row.guard ?? '')}
							oninput={(e) => update(i, 'guard', e.currentTarget.value)}
						/>

						<TextField
							label={$t('forms.commerce.after')}
							value={String(row.after ?? '')}
							oninput={(e) => update(i, 'after', e.currentTarget.value)}
						/>
					</div>
				</details>
			{:else if kind === 'unique'}
				<div class="grid gap-2 sm:grid-cols-2">
					{#if fieldOptions.length > 0}
						<div class="space-y-1 sm:col-span-2">
							<span class="block text-meta font-medium text-fg-muted"
								>{$t('forms.ux.uniqueFields')}</span
							>
							<div class="flex flex-wrap gap-2 rounded-control border border-input bg-field p-2">
								{#each fieldOptions as opt (opt.value)}
									<label class="inline-flex items-center gap-1.5 text-meta text-fg">
										<input
											type="checkbox"
											class="h-4 w-4 rounded border-input accent-primary"
											checked={strings(row.fields).includes(opt.value)}
											onchange={(e) =>
												toggleArrayItem(i, 'fields', opt.value, e.currentTarget.checked)}
										/>
										<span>{opt.label}</span>
									</label>
								{/each}
							</div>
						</div>
					{:else}
						<TextField
							label={$t('forms.commerce.fields')}
							value={strings(row.fields).join(', ')}
							onchange={(e) =>
								update(
									i,
									'fields',
									e.currentTarget.value
										.split(',')
										.map((v) => v.trim())
										.filter(Boolean)
								)}
						/>
					{/if}

					<Select
						label={$t('forms.commerce.on_conflict')}
						value={String(row.on_conflict).startsWith('merge:') ? 'merge' : 'refuse'}
						options={['refuse', 'merge'].map((v) => ({
							value: v,
							label: $t('forms.commerce.' + v)
						}))}
						onchange={(v) => v && update(i, 'on_conflict', v === 'merge' ? 'merge:' : 'refuse')}
					/>

					{#if String(row.on_conflict).startsWith('merge:')}
						{#if fieldOptions.length > 0}
							<label class="space-y-1">
								<span class="block text-meta font-medium text-fg-muted"
									>{$t('forms.commerce.mergeField')}</span
								>
								<select
									class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
									value={String(row.on_conflict).slice(6)}
									onchange={(e) => update(i, 'on_conflict', 'merge:' + e.currentTarget.value)}
								>
									<option value="">{$t('forms.ux.selectFieldPlaceholder')}</option>
									{#each fieldOptions as opt (opt.value)}
										<option value={opt.value}>{opt.label}</option>
									{/each}
								</select>
							</label>
						{:else}
							<TextField
								label={$t('forms.commerce.mergeField')}
								value={String(row.on_conflict).slice(6)}
								oninput={(e) => update(i, 'on_conflict', 'merge:' + e.currentTarget.value)}
							/>
						{/if}
					{/if}
				</div>
			{:else}
				<div class="grid gap-2 sm:grid-cols-2">
					{#each ['when', 'target_field', 'delta'] as col (col)}
						<TextField
							label={$t('forms.commerce.' + col)}
							value={String(row[col] ?? '')}
							oninput={(e) => update(i, col, e.currentTarget.value)}
						/>
					{/each}
				</div>
			{/if}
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
