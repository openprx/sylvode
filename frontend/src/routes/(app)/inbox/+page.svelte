<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { goto } from '$app/navigation';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import LoaderCircle from '@lucide/svelte/icons/loader-circle';
	import { issuesApi } from '#lib/api/issues.js';
	import {
		notificationsApi,
		type Notification,
		type NotificationType
	} from '#lib/api/notifications.js';
	import { projectsApi } from '#lib/api/projects.js';
	import { TITLE_KEYS, changeContentText, isChangeKind } from '#lib/notifications/change-text.js';
	import { nameOrSomeone } from '#lib/people/display.js';
	import { toast } from '#lib/stores/toast.js';
	import { adjustUnreadCount, setUnreadCount } from '#lib/stores/unread-notifications.js';
	import Button from '#lib/ui/button/Button.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import { timeAgo } from '#lib/utils/timeago.js';

	type InboxFilter = 'all' | 'unread' | 'mentions' | 'approvals';

	const FILTERS: readonly InboxFilter[] = ['all', 'unread', 'mentions', 'approvals'];

	let notifications = $state<Notification[]>([]);
	let loading = $state(true);
	let errorMessage = $state('');
	let operatingId = $state<string | null>(null);
	let navigatingId = $state<string | null>(null);
	let markingAll = $state(false);
	let activeFilter = $state<InboxFilter>('all');

	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- plain cache that nothing renders from
	const issueRouteCache = new Map<string, string>();

	onMount(async () => {
		await loadNotifications();
	});

	function isMention(item: Notification): boolean {
		return (
			item.type === 'mention' ||
			item.type === 'mentioned' ||
			item.content.startsWith('mentioned_by:')
		);
	}

	function isApproval(item: Notification): boolean {
		return (
			item.type.includes('approval') ||
			item.type.includes('draft') ||
			item.content.startsWith('approval_requested:') ||
			Boolean(item.link?.includes('/settings/drafts'))
		);
	}

	function matchesFilter(item: Notification, filter: InboxFilter): boolean {
		if (filter === 'all') return true;
		if (filter === 'unread') return !item.is_read;
		if (filter === 'mentions') return isMention(item);
		if (filter === 'approvals') return isApproval(item);
		return true;
	}

	const filterCounts = $derived.by(() => ({
		all: notifications.length,
		unread: notifications.filter((item) => !item.is_read).length,
		mentions: notifications.filter(isMention).length,
		approvals: notifications.filter(isApproval).length
	}));

	const filteredNotifications = $derived(
		notifications.filter((item) => matchesFilter(item, activeFilter))
	);

	const unreadNotifications = $derived.by(() =>
		filteredNotifications
			.filter((item) => !item.is_read)
			.sort((a, b) => new Date(b.created_at).getTime() - new Date(a.created_at).getTime())
	);

	const readNotifications = $derived.by(() =>
		filteredNotifications
			.filter((item) => item.is_read)
			.sort((a, b) => new Date(b.created_at).getTime() - new Date(a.created_at).getTime())
	);

	const totalUnread = $derived(filterCounts.unread);
	const totalRead = $derived(notifications.length - totalUnread);

	async function loadNotifications() {
		loading = true;
		errorMessage = '';
		const response = await notificationsApi.list();

		if (response.code !== 0) {
			notifications = [];
			errorMessage = describeResult(response);
		} else {
			notifications = response.data?.items ?? [];
		}

		loading = false;
	}

	function getNotificationIcon(type?: NotificationType): string {
		const iconMap: Record<string, string> = {
			mention:
				'M15 10l4.55-2.28A1 1 0 0121 8.62v6.76a1 1 0 01-1.45.9L15 14m-8 5a4 4 0 01-4-4V9a4 4 0 014-4h4a4 4 0 014 4v6a4 4 0 01-4 4H7z',
			mentioned:
				'M15 10l4.55-2.28A1 1 0 0121 8.62v6.76a1 1 0 01-1.45.9L15 14m-8 5a4 4 0 01-4-4V9a4 4 0 014-4h4a4 4 0 014 4v6a4 4 0 01-4 4H7z',
			assignment: 'M16 7V4H8v3M5 7h14l-1 13H6L5 7z',
			comment_reply: 'M8 10h8M8 14h5m8-3a9 9 0 11-4.18-7.6A9 9 0 0121 11.5z',
			issue_state_changed: 'M4.93 4.93A10 10 0 1119.07 19.07M20 4v5h-5',
			issue_priority_changed: 'M5 15l7-7 7 7',
			issue_update: 'M4.93 4.93A10 10 0 1119.07 19.07M20 4v5h-5',
			project_update: 'M3 11l18-5-5 18-2-7-7-2z',
			info: 'M12 8h.01M11 12h2v4h-2m9-4a10 10 0 11-20 0 10 10 0 0120 0z'
		};
		return (type && iconMap[type]) || iconMap.info;
	}

	function formatRelativeTime(dateText: string): string {
		return timeAgo(dateText, $t);
	}

	function getNotificationTitle(notification: Notification): string {
		if (isChangeKind(notification.type)) {
			return $t(TITLE_KEYS[notification.type]);
		}

		if (notification.issue_title) {
			return notification.issue_title;
		}

		if (notification.title.startsWith('notification.')) {
			return $t(notification.title);
		}

		switch (notification.type) {
			case 'mentioned':
			case 'mention':
				return $t('notification.mentionedTitle');
			default:
				return notification.title;
		}
	}

	const ALERT_SEVERITY_KEYS: Record<string, string> = {
		CRITICAL: 'notification.alertSeverity.critical',
		HIGH: 'notification.alertSeverity.high',
		MEDIUM: 'notification.alertSeverity.medium',
		LOW: 'notification.alertSeverity.low',
		INFO: 'notification.alertSeverity.info'
	};

	function alertNotificationContent(content: string): string | null {
		const translate = $t;
		const alertSeverity = content.match(/^alert_(opened|escalated):([A-Z]+):([\s\S]*)$/);
		if (alertSeverity) {
			const key =
				alertSeverity[1] === 'opened'
					? 'notification.alertOpenedContent'
					: 'notification.alertEscalatedContent';
			const severityKey = ALERT_SEVERITY_KEYS[alertSeverity[2]];
			const severity = severityKey ? translate(severityKey) : alertSeverity[2];
			return translate(key, {
				values: { severity, title: alertSeverity[3] }
			});
		}
		const withArgument: Array<[string, string, string]> = [
			['alert_task_completed:', 'notification.alertTaskCompletedContent', 'title'],
			['alert_task_failed:', 'notification.alertTaskFailedContent', 'title'],
			['alert_suppressed:', 'notification.alertSuppressedContent', 'rule'],
			['alert_source_throttled:', 'notification.alertSourceThrottledContent', 'source']
		];
		for (const [prefix, key, name] of withArgument) {
			if (content.startsWith(prefix)) {
				return translate(key, { values: { [name]: content.substring(prefix.length) } });
			}
		}
		return null;
	}

	function getNotificationContent(notification: Notification): string {
		if (isChangeKind(notification.type)) {
			return changeContentText(notification.type, notification.content, $t);
		}

		if (notification.content.startsWith('issue_assigned:')) {
			const issue = notification.content.substring('issue_assigned:'.length);
			return $t('notification.issueAssignedContent', { values: { issue } });
		}

		const alertContent = alertNotificationContent(notification.content);
		if (alertContent) {
			return alertContent;
		}

		if (notification.content.startsWith('approval_requested:')) {
			const [bot = '', operation = ''] = notification.content
				.substring('approval_requested:'.length)
				.split('|');
			return $t('notification.approvalRequestedContent', { values: { bot, operation } });
		}

		if (notification.content.startsWith('mentioned_by:')) {
			const actor = nameOrSomeone(notification.content.substring('mentioned_by:'.length), $t);
			return $t('notification.mentionedContent', { values: { actor } });
		}

		switch (notification.type) {
			case 'assignment':
				return $t('notification.issueAssignedContentFallback');
			case 'mentioned':
			case 'mention':
				return $t('notification.mentionedContentFallback');
			default:
				return notification.content;
		}
	}

	function safeInternalLink(link?: string): string | null {
		if (!link) return null;
		const trimmed = link.trim();
		if (trimmed.startsWith('/') && !trimmed.startsWith('//')) return trimmed;
		return null;
	}

	function hasTarget(notification: Notification): boolean {
		if (safeInternalLink(notification.link)) return true;
		if (notification.related_issue_id) return true;
		if (isApproval(notification) && notification.workspace_id) return true;
		if (
			notification.content.startsWith('alert_') &&
			notification.workspace_id &&
			notification.related_project_id
		) {
			return true;
		}
		if (notification.workspace_id && notification.related_project_id) return true;
		return false;
	}

	function emitUnreadCountChange(detail: { count?: number; delta?: number }) {
		if (detail.count === 0) {
			setUnreadCount(0);
		} else if (typeof detail.delta === 'number' && detail.delta !== 0) {
			adjustUnreadCount(detail.delta);
		} else if (typeof detail.count === 'number') {
			setUnreadCount(detail.count);
		}
		if (typeof window !== 'undefined') {
			window.dispatchEvent(new CustomEvent('sv:unread-count-change', { detail }));
		}
	}

	async function markRead(id: string) {
		const wasUnread = notifications.some((item) => item.id === id && !item.is_read);
		operatingId = id;
		const response = await notificationsApi.markRead(id);
		operatingId = null;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}

		notifications = notifications.map((item) =>
			item.id === id ? { ...item, is_read: true } : item
		);
		if (wasUnread) {
			const nextCount = notifications.filter((item) => !item.is_read).length;
			emitUnreadCountChange({ count: nextCount, delta: -1 });
		}
	}

	async function markAllRead() {
		if (markingAll || totalUnread === 0) return;
		markingAll = true;

		const response = await notificationsApi.markAllRead();
		markingAll = false;

		if (response.code === 0) {
			const unreadBefore = notifications.filter((item) => !item.is_read).length;
			notifications = notifications.map((item) =>
				item.is_read ? item : { ...item, is_read: true }
			);
			emitUnreadCountChange({ count: 0, delta: -unreadBefore });
			toast.success(get(t)('notification.markAllReadSuccess'));
			return;
		}

		toast.error(describeResult(response));
	}

	async function deleteNotification(id: string) {
		const ok = await confirmAction({
			tone: 'destructive',
			title: get(t)('uxP4.inbox.deleteTitle'),
			body: get(t)('uxP4.inbox.deleteBody'),
			confirmLabel: get(t)('uxP4.inbox.deleteConfirm')
		});
		if (!ok) return;

		const wasUnread = notifications.some((item) => item.id === id && !item.is_read);
		operatingId = id;
		const response = await notificationsApi.delete(id);
		operatingId = null;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}

		notifications = notifications.filter((item) => item.id !== id);
		if (wasUnread) {
			const nextCount = notifications.filter((item) => !item.is_read).length;
			emitUnreadCountChange({ count: nextCount, delta: -1 });
		}
	}

	async function resolveIssueRoute(issueId: string): Promise<string | null> {
		const cached = issueRouteCache.get(issueId);
		if (cached) {
			return cached;
		}

		const issueResponse = await issuesApi.get(issueId);
		if (issueResponse.code !== 0 || !issueResponse.data) {
			return null;
		}

		const projectResponse = await projectsApi.get(issueResponse.data.project_id);
		if (projectResponse.code !== 0 || !projectResponse.data) {
			return null;
		}

		const route = resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/issues/[issueId]', {
			workspaceId: projectResponse.data.workspace_id,
			projectId: projectResponse.data.id,
			issueId
		});
		issueRouteCache.set(issueId, route);
		return route;
	}

	async function resolveTargetRoute(notification: Notification): Promise<string | null> {
		const direct = safeInternalLink(notification.link);
		if (direct) return direct;

		if (notification.related_issue_id) {
			return resolveIssueRoute(notification.related_issue_id);
		}

		if (isApproval(notification) && notification.workspace_id) {
			return `/workspace/${encodeURIComponent(notification.workspace_id)}/settings/drafts`;
		}

		if (
			notification.content.startsWith('alert_') &&
			notification.workspace_id &&
			notification.related_project_id
		) {
			return `/workspace/${encodeURIComponent(notification.workspace_id)}/projects/${encodeURIComponent(notification.related_project_id)}/settings/alert-rules`;
		}

		if (notification.workspace_id && notification.related_project_id) {
			return `/workspace/${encodeURIComponent(notification.workspace_id)}/projects/${encodeURIComponent(notification.related_project_id)}`;
		}

		return null;
	}

	async function openNotification(notification: Notification) {
		if (navigatingId === notification.id || !hasTarget(notification)) return;
		navigatingId = notification.id;
		const route = await resolveTargetRoute(notification);
		if (!route) {
			navigatingId = null;
			toast.error(get(t)('notification.cannotLocateIssue'));
			return;
		}

		if (!notification.is_read) {
			await markRead(notification.id);
		}

		navigatingId = null;
		// eslint-disable-next-line svelte/no-navigation-without-resolve -- resolved in-app route
		void goto(route);
	}

	function handleCardKeydown(event: KeyboardEvent, item: Notification) {
		if (event.key === 'Enter' || event.key === ' ') {
			event.preventDefault();
			void openNotification(item);
		}
	}
</script>

{#snippet notificationBody(item: Notification, clickable: boolean, opening: boolean)}
	<div class="flex items-start justify-between gap-3">
		<div class="flex min-w-0 gap-3">
			{#if !item.is_read}
				<span class="mt-2 inline-block h-2.5 w-2.5 shrink-0 rounded-full bg-badge"></span>
			{/if}
			<div
				class="inline-flex h-8 w-8 shrink-0 items-center justify-center rounded-control bg-surface text-fg-muted"
			>
				{#if opening}
					<LoaderCircle size={16} class="animate-spin" aria-hidden="true" />
				{:else}
					<svg class="h-4 w-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
						<path
							stroke-linecap="round"
							stroke-linejoin="round"
							stroke-width="2"
							d={getNotificationIcon(item.type)}
						></path>
					</svg>
				{/if}
			</div>
			<div class="min-w-0">
				<p class="font-medium text-fg">
					{getNotificationTitle(item)}
				</p>
				<p class="mt-1 text-support text-fg-muted">
					{getNotificationContent(item)}
				</p>
			</div>
		</div>
		<div class="flex shrink-0 items-center gap-2 text-meta text-fg-muted">
			<span>{opening ? $t('uxP4.inbox.opening') : formatRelativeTime(item.created_at)}</span>
			{#if clickable}
				<ChevronRight size={15} aria-hidden="true" />
			{/if}
		</div>
	</div>
	<div class="mt-4 flex flex-wrap gap-2">
		{#if !item.is_read}
			<button
				type="button"
				onclick={(e) => {
					e.stopPropagation();
					void markRead(item.id);
				}}
				disabled={operatingId === item.id}
				class="rounded-control border border-line bg-raised px-3 py-1.5 text-label text-fg hover:bg-surface disabled:bg-surface disabled:text-fg-muted"
			>
				{operatingId === item.id ? $t('common.processing') : $t('notification.markRead')}
			</button>
		{/if}
		<button
			type="button"
			onclick={(e) => {
				e.stopPropagation();
				void deleteNotification(item.id);
			}}
			disabled={operatingId === item.id}
			class="rounded-control border border-line bg-raised px-3 py-1.5 text-label text-danger hover:bg-danger-soft disabled:bg-surface disabled:text-fg-muted"
		>
			{$t('common.delete')}
		</button>
	</div>
{/snippet}

{#snippet notificationCard(item: Notification)}
	{@const clickable = hasTarget(item)}
	{@const opening = navigatingId === item.id}
	{#if clickable}
		<div
			class="cursor-pointer rounded-card border border-line bg-raised p-4 transition-colors hover:bg-surface sm:p-5"
			role="button"
			tabindex="0"
			aria-busy={opening ? 'true' : undefined}
			data-notification-id={item.id}
			onclick={() => void openNotification(item)}
			onkeydown={(e) => handleCardKeydown(e, item)}
		>
			{@render notificationBody(item, true, opening)}
		</div>
	{:else}
		<div
			class="rounded-card border border-line bg-raised p-4 sm:p-5"
			data-notification-id={item.id}
		>
			{@render notificationBody(item, false, false)}
		</div>
	{/if}
{/snippet}

<div class="mx-auto max-w-7xl space-y-6">
	<div class="rounded-card border border-line bg-raised p-4 sm:p-5">
		<PageHeader
			flush
			title={$t('notification.title')}
			description={$t('notification.unreadReadCount', {
				values: { unread: totalUnread, read: totalRead }
			})}
			primary={{
				id: 'mark-all-read',
				label: markingAll ? $t('common.processing') : $t('notification.markAllRead'),
				kind: 'primary',
				run: markAllRead,
				disabledReason: markingAll
					? $t('common.processing')
					: totalUnread === 0
						? $t('notification.nothingUnread')
						: undefined
			}}
		/>

		<div
			class="mt-4 flex flex-wrap items-center gap-2"
			role="group"
			aria-label={$t('uxP4.inbox.filters.label')}
		>
			{#each FILTERS as filter (filter)}
				<button
					type="button"
					aria-pressed={activeFilter === filter}
					data-inbox-filter={filter}
					onclick={() => (activeFilter = filter)}
					class="inline-flex items-center gap-2 rounded-full border px-3 py-1.5 text-support font-medium transition-colors {activeFilter ===
					filter
						? 'border-fg bg-surface text-fg'
						: 'border-line bg-raised text-fg-muted hover:bg-surface hover:text-fg'}"
				>
					<span>{$t(`uxP4.inbox.filters.${filter}`)}</span>
					<span
						class="rounded-full px-1.5 py-0.5 text-meta tabular-nums {activeFilter === filter
							? 'bg-raised text-fg'
							: 'bg-surface text-fg-muted'}"
					>
						{filterCounts[filter]}
					</span>
				</button>
			{/each}
		</div>
	</div>

	{#if loading}
		<div class="space-y-3" role="status" aria-label={$t('notification.loading')}>
			<div class="rounded-card border border-line bg-raised p-4 sm:p-5 space-y-2">
				<Skeleton height="18px" width="35%" />
				<Skeleton height="14px" width="75%" />
			</div>
			<div class="rounded-card border border-line bg-raised p-4 sm:p-5 space-y-2">
				<Skeleton height="18px" width="42%" />
				<Skeleton height="14px" width="65%" />
			</div>
			<div class="rounded-card border border-line bg-raised p-4 sm:p-5 space-y-2">
				<Skeleton height="18px" width="30%" />
				<Skeleton height="14px" width="70%" />
			</div>
		</div>
	{:else if errorMessage}
		<div class="rounded-card border border-danger bg-danger-soft p-6 text-center">
			<p class="mb-2 text-support font-medium text-danger">{$t('notification.loadFailed')}</p>
			<p class="mb-4 text-support text-danger">{errorMessage}</p>
			<Button variant="secondary" size="sm" onclick={loadNotifications}>
				{$t('common.retry')}
			</Button>
		</div>
	{:else if notifications.length === 0}
		<div class="rounded-card border border-line bg-raised p-12 text-center">
			<div class="mb-3 flex justify-center text-fg-muted">
				<svg class="h-10 w-10" fill="none" stroke="currentColor" viewBox="0 0 24 24">
					<path
						stroke-linecap="round"
						stroke-linejoin="round"
						stroke-width="2"
						d="M15 17h5l-1.4-1.4a2 2 0 01-.6-1.44V11a6 6 0 00-4-5.66V5a2 2 0 10-4 0v.34A6 6 0 006 11v3.16a2 2 0 01-.6 1.44L4 17h5m6 0a3 3 0 01-6 0"
					></path>
				</svg>
			</div>
			<p class="text-support text-fg-muted">{$t('notification.noNotifications')}</p>
		</div>
	{:else if filteredNotifications.length === 0}
		<div
			class="rounded-card border border-line bg-raised p-10 text-center text-support text-fg-muted"
		>
			{$t('uxP4.inbox.emptyFilter')}
		</div>
	{:else}
		{#if unreadNotifications.length > 0 || activeFilter === 'unread'}
			<section class="space-y-3">
				<h2 class="text-subhead font-semibold text-fg">
					{$t('notification.unread')} ({unreadNotifications.length})
				</h2>
				{#if unreadNotifications.length === 0}
					<div class="rounded-card border border-line bg-raised p-5 text-support text-fg-muted">
						{$t('notification.noUnread')}
					</div>
				{:else}
					<div class="space-y-3">
						{#each unreadNotifications as item (item.id)}
							{@render notificationCard(item)}
						{/each}
					</div>
				{/if}
			</section>
		{/if}

		{#if activeFilter !== 'unread' && (readNotifications.length > 0 || unreadNotifications.length === 0)}
			<section class="space-y-3">
				<h2 class="text-subhead font-semibold text-fg">
					{$t('notification.read')} ({readNotifications.length})
				</h2>
				{#if readNotifications.length === 0}
					<div class="rounded-card border border-line bg-raised p-5 text-support text-fg-muted">
						{$t('notification.noRead')}
					</div>
				{:else}
					<div class="space-y-3">
						{#each readNotifications as item (item.id)}
							{@render notificationCard(item)}
						{/each}
					</div>
				{/if}
			</section>
		{/if}
	{/if}
</div>
