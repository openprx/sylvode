<svelte:options runes />

<script lang="ts">
	import { locale, t } from 'svelte-i18n';
	import { onDestroy } from 'svelte';
	import { SvelteSet } from 'svelte/reactivity';
	import Button from '../../ui/button/Button.svelte';
	import { formsApi, type FormField } from '../../api/forms';
	import { parseFields } from '../../forms/designer-schema';
	import { describeResult } from '../../i18n/describe';
	import { randomUuid } from '../../utils/uuid';
	import type { PluginManifestV3 } from '../../api/plugin-packages';
	import { eventsApi } from './api';
	import { tones, type RuleDraft, type Write } from './types';
	let {
		projectId,
		manifest,
		generation,
		onsaved
	}: { projectId: string; manifest: PluginManifestV3; generation: number; onsaved: () => void } =
		$props();
	type Row = { key: string; stale: boolean; draft: RuleDraft };
	let rows = $state<Row[]>([]),
		fields = $state.raw<Record<string, FormField[]>>({}),
		formNames = $state.raw<Record<string, string>>({}),
		editing = $state(false),
		busy = $state(false),
		error = $state(''),
		loaded = $state(false);
	let expected = 0,
		active = true,
		prior: { body: string; id: string } | undefined;
	onDestroy(() => {
		active = false;
	});
	const subs = $derived(manifest.events ?? []),
		kinds = $derived(manifest.kinds ?? []);
	const availableSubs = $derived(subs.filter((s) => kinds.some((k) => k.subscription === s.id)));

	function subscriptionLabel(subId: string): string {
		const sub = subs.find((s) => s.id === subId);
		const read = manifest.reads.find((r) => r.id === sub?.read);
		const formTitle = read ? formNames[read.form_key] || read.form_key.replace(/[_-]+/g, ' ') : '';
		const kindText = kinds
			.filter((k) => k.subscription === subId)
			.map((k) => (($locale?.startsWith('zh') && k.label.zh) || k.label.en || '').trim())
			.filter(Boolean)
			.join(' / ');
		if (formTitle && kindText) return `${formTitle} · ${kindText}`;
		return kindText || formTitle || subId.replace(/[._-]+/g, ' ');
	}

	const selectClass =
		'mt-1 block w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-support text-fg disabled:opacity-50';
	const labelClass = 'block text-meta font-medium text-fg';
	const checkboxClass = 'size-4 rounded-control border border-input accent-primary';
	function choices(sub: string) {
		const event = subs.find((s) => s.id === sub);
		const read = manifest.reads.find((r) => r.id === event?.read);
		return (fields[read?.form_key ?? ''] ?? []).filter(
			(f) => event?.fields.includes(f.key) && (f.type === 'boolean' || f.type === 'single_select')
		);
	}
	function newRule(subscription: string): RuleDraft {
		const sub = subs.find((s) => s.id === subscription)!,
			kind = kinds.find((k) => k.subscription === subscription)!;
		const write = sub.on[0];
		return {
			subscription,
			write,
			field: write === 'created' ? null : (choices(subscription)[0]?.key ?? null),
			from: null,
			to: null,
			kind: kind.key,
			sound: kind.sound,
			notify_actor: false,
			enabled: true
		};
	}
	async function edit() {
		if (busy) return;
		editing = true;
		loaded = false;
		busy = true;
		error = '';
		try {
			const r = await eventsApi.rules(projectId, manifest.key);
			if (!active) return;
			if (r.code !== 0 || !r.data) {
				error = describeResult(r);
				return;
			}
			if (r.data.generation !== generation) {
				error = $t('plugins.bindingChanged');
				onsaved();
				return;
			}
			const schema: Record<string, FormField[]> = {};
			const names: Record<string, string> = {};
			const wanted = new SvelteSet(manifest.reads.map((read) => read.form_key));
			for (let page = 1; wanted.size; page++) {
				const f = await formsApi.list(projectId, { page, per_page: 100 });
				if (!active) return;
				if (f.code !== 0 || !f.data) {
					error = describeResult(f);
					return;
				}
				for (const form of f.data.items) {
					if (wanted.delete(form.key)) {
						schema[form.key] = parseFields(form.schema);
						names[form.key] = form.name;
					}
				}
				if (page >= f.data.total_pages || !f.data.items.length) break;
			}
			fields = schema;
			formNames = names;
			expected = r.data.generation;
			rows = r.data.rules.map(({ id, stale, field_id, ...draft }) => ({
				key: id,
				stale:
					stale ||
					(!!field_id && !choices(draft.subscription).some((f) => f.field_id === field_id)),
				draft
			}));
			loaded = true;
			prior = undefined;
		} finally {
			if (active) busy = false;
		}
	}
	async function save() {
		if (!loaded || busy || rows.some((r) => r.draft.write === 'changed' && !r.draft.field)) return;
		const rules = rows.map((row) => $state.snapshot(row.draft));
		const body = JSON.stringify([expected, rules]);
		if (prior?.body !== body) prior = { body, id: randomUuid() };
		busy = true;
		error = '';
		const result = await eventsApi.saveRules(projectId, manifest.key, expected, prior.id, rules);
		if (!active) return;
		busy = false;
		if (result.code !== 0 || !result.data) {
			switch (result.error_code) {
				case 'stale_binding':
					loaded = false;
					error = $t('plugins.bindingChanged');
					onsaved();
					break;
				case 'rule_budget_exceeded':
					error = $t('pluginEvents.ruleBudget');
					break;
				case 'request_id_reused':
					prior = undefined;
					error = $t('pluginEvents.retrySave');
					break;
				default:
					error = describeResult(result);
			}
			return;
		}
		onsaved();
		editing = false;
	}
	function setWrite(d: RuleDraft, w: Write) {
		d.write = w;
		d.from = null;
		if (w === 'changed' && !d.field) d.field = choices(d.subscription)[0]?.key ?? null;
	}
</script>

{#if !editing}<Button variant="secondary" onclick={edit}>{$t('pluginEvents.rules')}</Button>
{:else}
	<section class="space-y-3 rounded-card border border-line p-3">
		<h4 class="text-subhead font-semibold">{$t('pluginEvents.rules')}</h4>
		{#if loaded}
			{#each rows as row (row.key)}
				{@const d = row.draft}
				{@const sub = subs.find((s) => s.id === d.subscription)}
				{@const options = choices(d.subscription)}
				{@const field = options.find((f) => f.key === d.field)}
				{@const values = field?.type === 'boolean' ? [true, false] : (field?.options ?? [])}
				<fieldset
					disabled={busy}
					class="grid gap-3 border-t border-line pt-3 text-support sm:grid-cols-2"
				>
					{#if row.stale}<p role="status" class="sm:col-span-2 text-fg-muted">
							{$t('pluginEvents.stale')}
						</p>{/if}
					<label class={labelClass}
						>{$t('pluginEvents.subscription')}
						<select
							class={selectClass}
							value={d.subscription}
							onchange={(e) => (row.draft = newRule(e.currentTarget.value))}
						>
							{#each availableSubs as s (s.id)}<option value={s.id}
									>{subscriptionLabel(s.id)}</option
								>{/each}</select
						></label
					>
					<label class={labelClass}
						>{$t('pluginEvents.write')}
						<select
							class={selectClass}
							value={d.write}
							onchange={(e) => setWrite(d, e.currentTarget.value as Write)}
						>
							{#each sub?.on ?? [] as w (w)}<option value={w}>{$t('pluginEvents.' + w)}</option
								>{/each}</select
						></label
					>
					<label class={labelClass}
						>{$t('pluginEvents.field')}
						<select
							class={selectClass}
							value={d.field ?? ''}
							onchange={(e) => {
								d.field = e.currentTarget.value || null;
								d.from = d.to = null;
							}}
						>
							{#if d.write === 'created'}<option value="">{$t('pluginEvents.any')}</option>{/if}
							{#each options as f (f.key)}<option value={f.key}>{f.label || f.key}</option
								>{/each}</select
						></label
					>
					{#if field}
						{#each ['from', 'to'] as side (side)}
							{@const direction = side === 'from' ? 'from' : 'to'}
							{#if direction === 'to' || d.write === 'changed'}
								<fieldset
									class="flex flex-wrap items-center gap-2 rounded-control border border-line bg-surface p-2"
								>
									<legend class="px-1 text-meta font-medium text-fg-muted"
										>{$t('pluginEvents.' + direction)}</legend
									>
									{#each values as v (v)}<label
											class="inline-flex items-center gap-1.5 text-support text-fg"
											><input
												type="checkbox"
												class={checkboxClass}
												checked={d[direction]?.includes(v) ?? false}
												onchange={(e) => {
													const list = (d[direction] ?? []).filter((x) => x !== v);
													if (e.currentTarget.checked) list.push(v);
													d[direction] = list.length ? list : null;
												}}
											/>
											{typeof v === 'boolean' ? $t('pluginEvents.' + v) : v}</label
										>{/each}
								</fieldset>{/if}{/each}{/if}
					<label class={labelClass}
						>{$t('pluginEvents.kind')}
						<select
							class={selectClass}
							value={d.kind}
							onchange={(e) => {
								d.kind = e.currentTarget.value;
								d.sound = kinds.find((k) => k.key === d.kind)!.sound;
							}}
						>
							{#each kinds.filter((k) => k.subscription === d.subscription) as k (k.key)}<option
									value={k.key}>{($locale === 'zh' && k.label.zh) || k.label.en}</option
								>{/each}</select
						></label
					>
					<label class={labelClass}
						>{$t('pluginEvents.sound')}
						<select class={selectClass} bind:value={d.sound}
							>{#each tones as tone (tone)}<option value={tone}
									>{$t('pluginEvents.tones.' + tone)}</option
								>{/each}</select
						></label
					>
					<label class="inline-flex items-center gap-2 text-support text-fg"
						><input type="checkbox" class={checkboxClass} bind:checked={d.notify_actor} />
						{$t('pluginEvents.actor')}</label
					>
					<label class="inline-flex items-center gap-2 text-support text-fg"
						><input type="checkbox" class={checkboxClass} bind:checked={d.enabled} />
						{$t('pluginEvents.enabled')}</label
					>
					<div class="sm:col-span-2 flex justify-end">
						<Button
							variant="danger-quiet"
							size="sm"
							onclick={() => (rows = rows.filter((r) => r.key !== row.key))}
							>{$t('pluginEvents.remove')}</Button
						>
					</div>
				</fieldset>{/each}
			<div class="flex flex-wrap gap-2">
				<Button
					variant="secondary"
					disabled={busy || rows.length >= 32 || !availableSubs.length}
					onclick={() =>
						rows.push({ key: randomUuid(), stale: false, draft: newRule(availableSubs[0].id) })}
					>{$t('pluginEvents.add')}</Button
				>
				<Button
					variant="primary"
					disabled={busy || rows.some((r) => r.draft.write === 'changed' && !r.draft.field)}
					onclick={save}>{$t('pluginEvents.save')}</Button
				>
			</div>{/if}
		{#if error}<p role="alert" class="text-support text-danger">{error}</p>
			<Button variant="secondary" disabled={busy} onclick={edit}>{$t('pluginEvents.reload')}</Button
			>{/if}
		<Button variant="secondary" disabled={busy} onclick={() => (editing = false)}
			>{$t('pluginEvents.close')}</Button
		>
	</section>{/if}
