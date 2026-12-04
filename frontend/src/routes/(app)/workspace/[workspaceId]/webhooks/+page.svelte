<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import Eye from '@lucide/svelte/icons/eye';
	import EyeOff from '@lucide/svelte/icons/eye-off';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import { agentTypeKey } from '#lib/admin/agent-types.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import { page } from '$app/state';
	import { botsApi } from '#lib/api/bots.js';
	import { membersApi, type WorkspaceMember } from '#lib/api/members.js';
	import {
		webhooksApi,
		type Webhook,
		type CreateWebhookData,
		type WebhookDelivery
	} from '#lib/api/webhooks.js';
	import { toast } from '#lib/stores/toast.js';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import Button from '#lib/ui/button/Button.svelte';
	import BotIcon from '#lib/components/BotIcon.svelte';
	import Input from '#lib/components/Input.svelte';
	import { FieldErrors, focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import Modal from '#lib/components/Modal.svelte';
	import ManagedNotice from '#lib/project/connection/ManagedNotice.svelte';
	import {
		managedBotIds,
		managedLock,
		parseManagedBy,
		pickableBots
	} from '#lib/project/connection/managed.js';
	import {
		WEBHOOK_EVENT_GROUPS,
		isWebhookEvent,
		toggleWebhookEvent,
		webhookEventGroupKey,
		webhookEventLabelKey
	} from '#lib/webhooks/events.js';

	const workspaceId = requireRouteParam(page.params.workspaceId, 'workspaceId');

	let loading = $state(true);
	let submitting = $state(false);
	let deletingId = $state<string | null>(null);
	let webhooks = $state<Webhook[]>([]);
	let botUsers = $state<WorkspaceMember[]>([]);
	/** Bots a project connection manages: their deliveries are not chosen on this page. */
	let managedBots = $state<Set<string>>(new Set());
	const choosableBots = $derived(pickableBots(botUsers, managedBots));

	let showModal = $state(false);
	let editingWebhook = $state<Webhook | null>(null);
	let botUserId = $state('');
	let showSecret = $state(false);
	let form = $state({
		url: '',
		events: ['issue.created'] as string[],
		is_active: true,
		secret: ''
	});

	let showDeliveriesModal = $state(false);
	let deliveriesLoading = $state(false);
	let selectedWebhook = $state<Webhook | null>(null);
	let deliveries = $state<WebhookDelivery[]>([]);
	let deliveriesPage = $state(1);
	let deliveriesPerPage = 20;
	let deliveriesTotal = $state(0);
	let deliveriesTotalPages = $state(1);

	let showDeliveryDetailModal = $state(false);
	let deliveryDetailLoading = $state(false);
	let selectedDelivery = $state<WebhookDelivery | null>(null);
	let deliveryTab = $state<'request' | 'response'>('request');

	onMount(async () => {
		await Promise.all([loadWebhooks(), loadBots()]);
	});

	async function loadWebhooks() {
		loading = true;
		const response = await webhooksApi.list(workspaceId);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else if (response.data) {
			webhooks = response.data.items ?? [];
		}
		loading = false;
	}

	const errors = new FieldErrors<'url' | 'events'>();

	function openCreate() {
		errors.clear();
		editingWebhook = null;
		showSecret = false;
		form = { url: '', events: ['issue.created'], is_active: true, secret: '' };
		botUserId = '';
		showModal = true;
	}

	function openEdit(webhook: Webhook) {
		errors.clear();
		editingWebhook = webhook;
		showSecret = false;
		form = {
			url: webhook.url,
			events: webhook.events,
			is_active: webhook.is_active ?? webhook.active ?? true,
			// The secret is never returned after creation; leave the field empty to keep it.
			secret: ''
		};
		botUserId = webhook.bot_user_id ?? '';
		showModal = true;
	}

	function generateSecret() {
		const bytes = new Uint8Array(32);
		crypto.getRandomValues(bytes);
		form.secret = Array.from(bytes, (b) => b.toString(16).padStart(2, '0')).join('');
		showSecret = true;
	}

	function editWebhook(webhook: Webhook) {
		openEdit(webhook);
	}

	async function loadBots() {
		const response = await membersApi.list(workspaceId);
		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}
		botUsers = (response.data?.items ?? []).filter((member) => member.entity_type === 'bot');
		// Which of them a connection manages is read from the Bots list. That list is for owners
		// and admins; for anyone else it stays empty and the picker is unchanged.
		const bots = await botsApi.list(workspaceId);
		managedBots = bots.code === 0 ? managedBotIds(bots.data ?? []) : new Set();
	}

	const firstEvent = WEBHOOK_EVENT_GROUPS[0]?.events[0];

	function toggleEvent(eventName: string) {
		form.events = toggleWebhookEvent(form.events, eventName);
		errors.clear('events');
	}

	async function saveWebhook() {
		errors.clear();
		if (!form.url.trim()) {
			errors.set('url', get(t)('webhook.enterUrl'));
			void focusFirstInvalid();
			return;
		}
		if (form.events.length === 0) {
			errors.set('events', get(t)('webhook.selectOneEvent'));
			void focusFirstInvalid();
			return;
		}

		submitting = true;
		const payload: CreateWebhookData = {
			url: form.url.trim(),
			events: form.events,
			is_active: form.is_active,
			active: form.is_active,
			secret: form.secret.trim() || undefined,
			bot_user_id: botUserId || undefined
		};

		const response = editingWebhook
			? await webhooksApi.update(workspaceId, editingWebhook.id, payload)
			: await webhooksApi.create(workspaceId, payload);

		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)(editingWebhook ? 'webhook.updated' : 'webhook.created'));
			showModal = false;
			await loadWebhooks();
		}

		submitting = false;
	}

	async function deleteWebhook(webhook: Webhook) {
		const urlValues = { values: { url: webhook.url } };
		if (
			!(await confirmAction({
				tone: 'destructive',
				title: get(t)('webhook.deleteTitle', urlValues),
				body: get(t)('webhook.deleteBody'),
				confirmLabel: get(t)('webhook.deleteAction', urlValues)
			}))
		) {
			return;
		}

		deletingId = webhook.id;
		const response = await webhooksApi.delete(workspaceId, webhook.id);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)('webhook.deleted'));
			await loadWebhooks();
		}
		deletingId = null;
	}

	async function viewDeliveries(webhook: Webhook) {
		selectedWebhook = webhook;
		deliveriesPage = 1;
		deliveries = [];
		deliveriesTotal = 0;
		deliveriesTotalPages = 1;
		showDeliveriesModal = true;
		await loadDeliveries(1);
	}

	async function loadDeliveries(pageToLoad: number = deliveriesPage) {
		if (!selectedWebhook) return;

		deliveriesLoading = true;
		const response = await webhooksApi.listDeliveries(
			workspaceId,
			selectedWebhook.id,
			pageToLoad,
			deliveriesPerPage
		);
		if (response.code !== 0) {
			toast.error(describeResult(response));
			deliveries = [];
			deliveriesTotal = 0;
			deliveriesTotalPages = 1;
		} else if (response.data) {
			deliveries = response.data.items ?? [];
			deliveriesTotal = response.data.total ?? 0;
			deliveriesPage = response.data.page ?? pageToLoad;
			deliveriesTotalPages = Math.max(1, response.data.total_pages ?? 1);
		}
		deliveriesLoading = false;
	}

	async function openDeliveryDetail(delivery: WebhookDelivery) {
		if (!selectedWebhook) return;
		showDeliveryDetailModal = true;
		deliveryDetailLoading = true;
		deliveryTab = 'request';
		selectedDelivery = delivery;

		const response = await webhooksApi.getDelivery(workspaceId, selectedWebhook.id, delivery.id);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else if (response.data) {
			selectedDelivery = response.data;
		}

		deliveryDetailLoading = false;
	}

	function deliveryEventLabel(eventType: string): string {
		if (!isWebhookEvent(eventType)) return eventType;
		const key = webhookEventLabelKey(eventType);
		const translated = $t(key);
		return translated === key ? eventType : translated;
	}

	function formatDate(dateText: string): string {
		return new Date(dateText).toLocaleString(get(locale) === 'en' ? 'en-US' : 'zh-CN', {
			year: 'numeric',
			month: '2-digit',
			day: '2-digit',
			hour: '2-digit',
			minute: '2-digit'
		});
	}

	function getBotName(botId: string | null | undefined): string {
		if (!botId) return '';
		const bot = botUsers.find((item) => item.user_id === botId);
		return bot?.name || get(t)('people.someone');
	}

	function getBotType(botId: string | null | undefined): string {
		if (!botId) return '';
		const bot = botUsers.find((item) => item.user_id === botId);
		return get(t)(agentTypeKey(bot?.agent_type) ?? 'admin.botBadge');
	}

	function getDeliveryStatus(delivery: WebhookDelivery): {
		label: string;
		className: string;
	} {
		if (delivery.response_status === null) {
			return {
				label: delivery.error ?? get(t)('uxGuardrails.webhook.networkError'),
				className: 'bg-danger-soft text-danger'
			};
		}
		if (delivery.response_status >= 200 && delivery.response_status <= 299) {
			return {
				label: get(t)('uxGuardrails.webhook.deliverySuccess', {
					values: { status: delivery.response_status }
				}),
				className: 'bg-success-soft text-success'
			};
		}
		if (delivery.response_status >= 400 && delivery.response_status <= 499) {
			return {
				label: get(t)('uxGuardrails.webhook.deliveryClientError', {
					values: { status: delivery.response_status }
				}),
				className: 'bg-warning-soft text-warning'
			};
		}
		if (delivery.response_status >= 500) {
			return {
				label: get(t)('uxGuardrails.webhook.deliveryServerError', {
					values: { status: delivery.response_status }
				}),
				className: 'bg-danger-soft text-danger'
			};
		}
		return {
			label: String(delivery.response_status),
			className: 'bg-surface text-fg-muted'
		};
	}

	function formatDuration(durationMs: number | null): string {
		if (durationMs === null || durationMs === undefined) return '--';
		return `${durationMs}ms`;
	}

	function getPageNumbers(current: number, totalCount: number): Array<number | '...'> {
		if (totalCount <= 7) {
			return Array.from({ length: totalCount }, (_, i) => i + 1);
		}

		// eslint-disable-next-line svelte/prefer-svelte-reactivity -- local scratch collection, not reactive state
		const pages = new Set<number>([1, totalCount, current - 1, current, current + 1]);
		if (current <= 3) {
			pages.add(2);
			pages.add(3);
		}
		if (current >= totalCount - 2) {
			pages.add(totalCount - 1);
			pages.add(totalCount - 2);
		}

		const sorted = [...pages].filter((p) => p >= 1 && p <= totalCount).sort((a, b) => a - b);
		const result: Array<number | '...'> = [];
		for (let i = 0; i < sorted.length; i += 1) {
			const pageNum = sorted[i];
			const prev = sorted[i - 1];
			if (i > 0 && pageNum - prev > 1) {
				result.push('...');
			}
			result.push(pageNum);
		}
		return result;
	}

	function goToDeliveriesPage(pageNum: number) {
		if (pageNum < 1 || pageNum > deliveriesTotalPages || pageNum === deliveriesPage) {
			return;
		}
		deliveriesPage = pageNum;
		void loadDeliveries(pageNum);
	}

	function formatJson(value: unknown): string {
		if (value === null || value === undefined) return '';
		try {
			return JSON.stringify(value, null, 2);
		} catch {
			return String(value);
		}
	}

	function formatHeaders(headers: Record<string, unknown> | null): string {
		if (!headers) return '';
		return Object.entries(headers)
			.map(([key, value]) => `${key}: ${String(value)}`)
			.join('\n');
	}

	function formatResponseBody(body: string | null): string {
		if (!body) return '';
		try {
			const parsed = JSON.parse(body);
			return JSON.stringify(parsed, null, 2);
		} catch {
			return body;
		}
	}

	function buildRequestText(delivery: WebhookDelivery | null): string {
		if (!delivery || !selectedWebhook) return '';
		const payloadText = formatJson(delivery.payload);
		const headerText = formatHeaders(delivery.request_headers);
		return `POST ${selectedWebhook.url}\n${headerText}\n\n${payloadText}`;
	}

	function buildResponseText(delivery: WebhookDelivery | null): string {
		if (!delivery) return '';
		if (delivery.response_status === null) {
			return `ERROR\n\n${delivery.error ?? get(t)('uxGuardrails.webhook.networkError')}`;
		}
		return `HTTP ${delivery.response_status}\n\n${formatResponseBody(delivery.response_body)}`;
	}
</script>

<div class="mx-auto max-w-7xl space-y-6">
	<PageHeader
		flush
		title={$t('webhook.title')}
		description={$t('webhook.subtitle')}
		primary={{ id: 'primary', label: $t('webhook.create'), kind: 'primary', run: openCreate }}
	/>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-fg-muted">
			{$t('common.loading')}
		</div>
	{:else if webhooks.length === 0}
		<div class="rounded-card border border-line bg-raised p-10 text-center text-fg-muted">
			{$t('webhook.empty')}
		</div>
	{:else}
		<div class="overflow-hidden rounded-card border border-line bg-raised">
			<div class="overflow-x-auto">
				<table class="min-w-full divide-y divide-line">
					<thead class="bg-nav">
						<tr>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('webhook.url')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('webhook.events')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('webhook.linkedBot')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('common.status')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('common.createdAt')}</th
							>
							<th class="px-4 py-3 text-right text-meta font-medium text-fg-muted"
								>{$t('common.actions')}</th
							>
						</tr>
					</thead>
					<tbody class="divide-y divide-line bg-raised">
						{#each webhooks as webhook (webhook.id)}
							{@const lock = managedLock(parseManagedBy(webhook.managed_by))}
							<tr>
								<td class="max-w-xs px-4 py-3 text-support text-fg">{webhook.url}</td>
								<td class="px-4 py-3 text-support text-fg-muted">{webhook.events.join(', ')}</td>
								<td class="px-4 py-3 text-support text-fg-muted">
									{#if webhook.bot_user_id}
										<div
											class="inline-flex items-center gap-1.5 rounded-full bg-surface px-2 py-0.5 text-meta font-medium text-fg"
										>
											<BotIcon class="h-3.5 w-3.5" title={$t('admin.botBadge')} />
											<span
												>{getBotName(webhook.bot_user_id)} ({getBotType(webhook.bot_user_id)})</span
											>
										</div>
									{:else}
										<span class="text-fg-muted">{$t('webhook.noBot')}</span>
									{/if}
									{#if parseManagedBy(webhook.managed_by)}
										{@const managed = parseManagedBy(webhook.managed_by)}
										{#if managed}
											<div class="mt-1"><ManagedNotice {workspaceId} managedBy={managed} /></div>
										{/if}
									{/if}
								</td>
								<td class="px-4 py-3 text-support">
									<span
										class="inline-flex rounded-full px-2.5 py-1 text-meta font-medium {(webhook.is_active ??
										webhook.active)
											? 'bg-success-soft text-success'
											: 'bg-surface text-fg'}"
										>{(webhook.is_active ?? webhook.active)
											? $t('uxGuardrails.webhook.statusActive')
											: $t('uxGuardrails.webhook.statusInactive')}</span
									>
								</td>
								<td class="px-4 py-3 text-support text-fg-muted"
									>{formatDate(webhook.created_at)}</td
								>
								<td class="px-4 py-3 text-right">
									<div class="flex items-center justify-end gap-3">
										<button
											class="text-label text-fg-muted hover:text-fg motion-safe:transition-colors"
											onclick={() => viewDeliveries(webhook)}>{$t('webhook.records')}</button
										>

										{#if lock.disabled}
											{@const lockTitle = lock.reasonKey ? $t(lock.reasonKey) : undefined}
											<Button variant="text" size="sm" disabled title={lockTitle}
												>{$t('common.edit')}</Button
											>
											<Button variant="text" size="sm" disabled title={lockTitle}
												>{$t('common.delete')}</Button
											>
										{:else}
											<button
												class="text-label text-fg-muted hover:text-fg motion-safe:transition-colors"
												onclick={() => editWebhook(webhook)}>{$t('common.edit')}</button
											>

											<button
												class="text-label text-fg-muted hover:text-danger motion-safe:transition-colors disabled:text-fg-muted disabled:cursor-not-allowed"
												disabled={deletingId === webhook.id}
												onclick={() => deleteWebhook(webhook)}
											>
												{$t('common.delete')}
											</button>
										{/if}
									</div>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		</div>
	{/if}
</div>

<Modal
	bind:open={showModal}
	title={editingWebhook ? $t('webhook.edit') : $t('webhook.create')}
	maxWidthClass="max-w-2xl"
>
	<form
		novalidate
		onsubmit={(event) => {
			event.preventDefault();
			saveWebhook();
		}}
		class="space-y-4"
	>
		<Input
			type="url"
			label={$t('webhook.url')}
			bind:value={form.url}
			error={errors.get('url')}
			oninput={() => errors.clear('url')}
			required
			placeholder={$t('placeholders.webhookUrl')}
		/>
		<div>
			<div class="mb-1 flex items-center justify-between gap-2">
				<label class="block text-support font-medium text-fg" for="webhook-secret">
					{$t('webhook.secretOptional')}
				</label>
				<Button variant="text" size="sm" onclick={generateSecret}>
					<RefreshCw size={14} aria-hidden="true" />
					{$t('uxGuardrails.webhook.generateSecret')}
				</Button>
			</div>
			<div class="relative flex items-center">
				<input
					id="webhook-secret"
					type={showSecret ? 'text' : 'password'}
					bind:value={form.secret}
					placeholder={$t('uxP4.webhooks.secretPlaceholder')}
					autocomplete="new-password"
					class="w-full rounded-control border border-input bg-field py-2 pl-3 pr-10 font-mono text-label text-fg placeholder:font-sans placeholder:text-fg-muted"
				/>
				<button
					type="button"
					class="absolute right-2 inline-flex h-7 w-7 items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg"
					aria-label={showSecret
						? $t('uxGuardrails.webhook.hideSecret')
						: $t('uxGuardrails.webhook.showSecret')}
					onclick={() => (showSecret = !showSecret)}
				>
					{#if showSecret}
						<EyeOff size={16} aria-hidden="true" />
					{:else}
						<Eye size={16} aria-hidden="true" />
					{/if}
				</button>
			</div>
			{#if editingWebhook}
				<p class="mt-1 text-meta text-fg-muted">
					{$t('uxGuardrails.webhook.secretKeepHint')}
				</p>
			{/if}
		</div>
		<div>
			<label class="mb-1 block text-support font-medium text-fg" for="botUserId"
				>{$t('webhook.linkedBot')}</label
			>
			<select
				id="botUserId"
				bind:value={botUserId}
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="">{$t('webhook.noBot')}</option>
				{#each choosableBots as bot (bot.user_id)}
					<option value={bot.user_id}>{bot.name} ({getBotType(bot.user_id)})</option>
				{/each}
			</select>
		</div>
		<label class="flex items-center gap-2 text-support text-fg">
			<input
				type="checkbox"
				class="h-4 w-4 rounded border-input accent-primary"
				bind:checked={form.is_active}
			/>
			{$t('webhook.enable')}
		</label>

		<fieldset aria-describedby={errors.get('events') ? 'webhook-events-error' : undefined}>
			<legend class="mb-2 text-support font-medium text-fg">{$t('webhook.eventTypes')}</legend>
			<div class="space-y-3">
				{#each WEBHOOK_EVENT_GROUPS as entry (entry.group)}
					<fieldset data-testid="webhook-event-group" data-group={entry.group}>
						<legend class="mb-1 text-meta font-semibold text-fg-muted">
							{$t(webhookEventGroupKey(entry.group))}
						</legend>
						<div class="grid grid-cols-1 gap-1 sm:grid-cols-2">
							{#each entry.events as eventName (eventName)}
								<label class="flex items-center gap-2 text-support text-fg">
									<input
										type="checkbox"
										value={eventName}
										class="h-4 w-4 rounded border-input accent-primary"
										aria-invalid={errors.get('events') && eventName === firstEvent
											? 'true'
											: undefined}
										checked={form.events.includes(eventName)}
										onchange={() => toggleEvent(eventName)}
									/>
									<span>{$t(webhookEventLabelKey(eventName))}</span>
									<code class="text-meta text-fg-muted">{eventName}</code>
								</label>
							{/each}
						</div>
					</fieldset>
				{/each}
			</div>
			{#if errors.get('events')}
				<p id="webhook-events-error" class="mt-2 text-support text-danger">
					{errors.get('events')}
				</p>
			{/if}
		</fieldset>

		<div class="flex justify-end gap-2 pt-2">
			<Button variant="secondary" onclick={() => (showModal = false)}>{$t('common.cancel')}</Button>

			<Button variant="primary" type="submit" loading={submitting}
				>{editingWebhook ? $t('common.save') : $t('common.create')}</Button
			>
		</div>
	</form>
</Modal>

<Modal
	bind:open={showDeliveriesModal}
	title={selectedWebhook
		? `${$t('webhook.deliveries')} · ${selectedWebhook.url}`
		: $t('webhook.deliveries')}
	maxWidthClass="max-w-4xl"
	onclose={() => {
		showDeliveryDetailModal = false;
		selectedDelivery = null;
	}}
>
	<div class="space-y-4">
		{#if deliveriesLoading}
			<div class="rounded-control border border-line p-4 text-support text-fg-muted">
				{$t('webhook.loadingDeliveries')}
			</div>
		{:else if deliveries.length === 0}
			<div class="rounded-control border border-line p-4 text-support text-fg-muted">
				{$t('webhook.noDeliveries')}
			</div>
		{:else}
			<div class="overflow-x-auto rounded-card border border-line">
				<table class="min-w-full divide-y divide-line text-support">
					<thead class="bg-nav">
						<tr>
							<th class="px-3 py-2 text-left text-meta font-medium text-fg-muted"
								>{$t('webhook.deliveryTime')}</th
							>
							<th class="px-3 py-2 text-left text-meta font-medium text-fg-muted"
								>{$t('webhook.deliveryEvent')}</th
							>
							<th class="px-3 py-2 text-left text-meta font-medium text-fg-muted"
								>{$t('webhook.deliveryStatus')}</th
							>
							<th class="px-3 py-2 text-left text-meta font-medium text-fg-muted"
								>{$t('webhook.deliveryDuration')}</th
							>
							<th class="px-3 py-2 text-right text-meta font-medium text-fg-muted"
								>{$t('common.actions')}</th
							>
						</tr>
					</thead>
					<tbody class="divide-y divide-line bg-raised">
						{#each deliveries as delivery (delivery.id)}
							<tr>
								<td class="px-3 py-2 text-fg">{formatDate(delivery.created_at)}</td>
								<td class="px-3 py-2 text-fg">
									<div>{deliveryEventLabel(delivery.event_type)}</div>
									{#if deliveryEventLabel(delivery.event_type) !== delivery.event_type}
										<div class="font-mono text-meta text-fg-muted">{delivery.event_type}</div>
									{/if}
								</td>
								<td class="px-3 py-2">
									<span
										class={`inline-flex rounded-full px-2 py-0.5 text-meta font-medium ${getDeliveryStatus(delivery).className}`}
									>
										{getDeliveryStatus(delivery).label}
									</span>
								</td>
								<td class="px-3 py-2 text-fg">{formatDuration(delivery.duration_ms)}</td>
								<td class="px-3 py-2 text-right">
									<button
										class="text-label text-fg-muted hover:text-fg motion-safe:transition-colors"
										onclick={() => openDeliveryDetail(delivery)}
									>
										{$t('webhook.deliveryDetail')}
									</button>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>

			<div class="flex items-center justify-between text-support">
				<div class="text-fg-muted">
					{$t('webhook.deliveryPagination', {
						values: { total: deliveriesTotal, page: deliveriesPage, pages: deliveriesTotalPages }
					})}
				</div>
				<div class="flex items-center gap-1">
					<button
						class="rounded border border-input px-2 py-1 text-fg-muted disabled:bg-surface disabled:text-fg-muted disabled:cursor-not-allowed"
						disabled={deliveriesPage <= 1}
						onclick={() => goToDeliveriesPage(deliveriesPage - 1)}
					>
						{$t('webhook.prevPage')}
					</button>
					{#each getPageNumbers(deliveriesPage, deliveriesTotalPages) as pageNum, index (index)}
						{#if pageNum === '...'}
							<span class="px-2 py-1 text-fg-muted">...</span>
						{:else}
							<button
								class={`rounded px-2 py-1 ${
									pageNum === deliveriesPage
										? 'bg-selected text-fg'
										: 'border border-input text-fg-muted'
								}`}
								onclick={() => goToDeliveriesPage(pageNum)}
							>
								{pageNum}
							</button>
						{/if}
					{/each}
					<button
						class="rounded border border-input px-2 py-1 text-fg-muted disabled:bg-surface disabled:text-fg-muted disabled:cursor-not-allowed"
						disabled={deliveriesPage >= deliveriesTotalPages}
						onclick={() => goToDeliveriesPage(deliveriesPage + 1)}
					>
						{$t('webhook.nextPage')}
					</button>
				</div>
			</div>
		{/if}
	</div>
</Modal>

<Modal
	bind:open={showDeliveryDetailModal}
	title={selectedDelivery
		? `${$t('webhook.deliveryDetailTitle')} · ${selectedDelivery.id.slice(0, 8)}`
		: $t('webhook.deliveryDetailTitle')}
	maxWidthClass="max-w-4xl"
>
	{#if deliveryDetailLoading}
		<div class="text-support text-fg-muted">{$t('webhook.loadingDetail')}</div>
	{:else if selectedDelivery}
		<div class="space-y-4">
			<div class="flex items-center gap-2 border-b border-line pb-2">
				<button
					class={`px-3 py-1 text-label rounded-control motion-safe:transition-colors ${
						deliveryTab === 'request' ? 'bg-selected text-fg' : 'text-fg-muted hover:text-fg'
					}`}
					onclick={() => (deliveryTab = 'request')}>{$t('webhook.request')}</button
				>

				<button
					class={`px-3 py-1 text-label rounded-control motion-safe:transition-colors ${
						deliveryTab === 'response' ? 'bg-selected text-fg' : 'text-fg-muted hover:text-fg'
					}`}
					onclick={() => (deliveryTab = 'response')}>{$t('webhook.response')}</button
				>
			</div>

			{#if deliveryTab === 'request'}
				<pre
					class="max-h-[480px] overflow-auto rounded-card bg-surface p-4 text-fg font-mono text-meta sm:text-support whitespace-pre-wrap">{buildRequestText(
						selectedDelivery
					)}</pre>
			{:else}
				<pre
					class="max-h-[480px] overflow-auto rounded-card bg-surface p-4 text-fg font-mono text-meta sm:text-support whitespace-pre-wrap">{buildResponseText(
						selectedDelivery
					)}</pre>
			{/if}
		</div>
	{/if}
</Modal>
