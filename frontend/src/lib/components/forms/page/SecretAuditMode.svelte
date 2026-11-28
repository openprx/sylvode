<svelte:options runes />

<script lang="ts">
	/**
	 * The secret access log of the open form (owners and admins): who set, replaced, cleared or
	 * revealed a secret and every refused attempt, newest first, paged by the server's cursor.
	 * The log never holds a value.
	 */
	import { KeyRound } from '@lucide/svelte';
	import { t } from 'svelte-i18n';
	import { describeResult } from '#lib/i18n/describe.js';
	import { type FormSecretAuditItem, formsApi } from '#lib/api/forms.js';
	import Button from '#lib/ui/button/Button.svelte';
	import { fieldLabel } from '#lib/forms/field-options.js';
	import { formatDate } from '#lib/forms/record-format.js';
	import { getFormsPageContext } from '#lib/forms/state/context.js';

	const PAGE_SIZE = 50;

	const fp = getFormsPageContext();
	const s = fp.state;

	let items = $state<FormSecretAuditItem[]>([]);
	let nextCursor = $state<string | null>(null);
	let loading = $state(false);
	let failure = $state<string | null>(null);
	let fieldKey = $state('');
	// Bumped on every reload so a slow answer for an older filter or form is dropped.
	let generation = 0;

	const formId = $derived(s.selectedForm?.id ?? '');

	$effect(() => {
		void formId;
		void fieldKey;
		void load(false);
	});

	async function load(more: boolean) {
		if (!formId) return;
		const mine = ++generation;
		loading = true;
		failure = null;
		const result = await formsApi.listSecretAudit(formId, {
			field_key: fieldKey || undefined,
			cursor: more ? (nextCursor ?? undefined) : undefined,
			limit: PAGE_SIZE
		});
		if (mine !== generation) return;
		loading = false;
		if (result.code !== 0 || !result.data) {
			failure = describeResult(result, $t('lowcode.forms.secret.audit.failed'));
			if (!more) {
				items = [];
				nextCursor = null;
			}
			return;
		}
		items = more ? [...items, ...result.data.items] : result.data.items;
		nextCursor = result.data.next_cursor;
	}

	function actor(item: FormSecretAuditItem): string {
		const kind = ['user', 'bot', 'delegated', 'system'].includes(item.actor_kind)
			? $t(`lowcode.forms.secret.audit.actors.${item.actor_kind}`)
			: item.actor_kind;
		const member = item.actor_id
			? s.workspaceMembers.find((entry) => entry.user_id === item.actor_id)
			: undefined;
		const name = member?.name?.trim() || member?.email?.trim() || '';
		return name ? `${name} · ${kind}` : kind;
	}

	const KNOWN_EVENTS = [
		'set',
		'replaced',
		'cleared',
		'revealed',
		'reveal_denied',
		'reveal_rate_limited',
		'reveal_unavailable',
		'field_removed'
	];

	/** The wording of an event; an event of a newer server shows its code. */
	function eventLabel(event: string): string {
		return KNOWN_EVENTS.includes(event) ? $t(`lowcode.forms.secret.audit.events.${event}`) : event;
	}

	function fieldName(key: string): string {
		const field = s.fields.find((item) => item.key === key);
		return field ? fieldLabel(field) : key;
	}
</script>

<section class="rounded-card border border-line bg-raised p-4" data-form-mode="secret-audit">
	<div class="mb-3 flex flex-col gap-3 sm:flex-row sm:items-start sm:justify-between">
		<div>
			<div class="flex items-center gap-2">
				<KeyRound class="h-4 w-4 text-fg-muted" aria-hidden="true" />
				<h3 class="text-body font-semibold text-fg">{$t('lowcode.forms.secret.audit.title')}</h3>
			</div>
			<p class="mt-1 text-support text-fg-muted">
				{$t('lowcode.forms.secret.audit.description')}
			</p>
		</div>

		<label class="space-y-1 sm:w-56">
			<span class="text-meta font-medium text-fg-muted"
				>{$t('lowcode.forms.secret.audit.filterField')}</span
			>
			<select
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				bind:value={fieldKey}
				data-secret-audit-field
			>
				<option value="">{$t('lowcode.forms.secret.audit.allFields')}</option>
				{#each s.secretFields as field (field.key)}
					<option value={field.key}>{fieldLabel(field)}</option>
				{/each}
			</select>
		</label>
	</div>

	{#if failure}
		<p class="mb-2 text-support text-danger" role="alert">{failure}</p>
	{/if}

	{#if items.length > 0}
		<div class="overflow-x-auto rounded-card border border-line">
			<table class="w-full text-meta" data-secret-audit-table>
				<thead class="bg-nav text-fg-muted">
					<tr>
						{#each ['time', 'event', 'actor', 'record', 'field', 'origin'] as column (column)}
							<th class="px-3 py-2 text-start font-medium whitespace-nowrap"
								>{$t(`lowcode.forms.secret.audit.columns.${column}`)}</th
							>
						{/each}
					</tr>
				</thead>
				<tbody class="divide-y divide-line">
					{#each items as item (item.id)}
						<tr data-secret-audit-row={item.id} data-secret-audit-event={item.event}>
							<td class="px-3 py-2 whitespace-nowrap tabular-nums"
								>{formatDate(item.occurred_at)}</td
							>
							<td class="px-3 py-2 whitespace-nowrap text-fg">{eventLabel(item.event)}</td>
							<td class="px-3 py-2">{actor(item)}</td>
							<td
								class="max-w-32 truncate px-3 py-2 font-mono"
								dir="ltr"
								title={item.record_id ?? undefined}>{item.record_id ?? '—'}</td
							>
							<td class="px-3 py-2">{fieldName(item.field_key)}</td>
							<td class="px-3 py-2 font-mono" dir="ltr">{item.client_ip ?? '—'}</td>
						</tr>
					{/each}
				</tbody>
			</table>
		</div>
	{:else if loading}
		<p class="text-support text-fg-muted">{$t('lowcode.forms.secret.audit.loading')}</p>
	{:else if !failure}
		<p class="text-support text-fg-muted" data-secret-audit-empty>
			{$t('lowcode.forms.secret.audit.empty')}
		</p>
	{/if}

	{#if nextCursor}
		<div class="mt-3 flex justify-center">
			<Button size="sm" variant="secondary" {loading} onclick={() => load(true)}>
				{$t('lowcode.forms.secret.audit.loadMore')}
			</Button>
		</div>
	{/if}
</section>
