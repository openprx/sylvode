<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { goto } from '$app/navigation';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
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
	import { timeAgo } from '#lib/utils/timeago.js';

	let notifications = $state<Notification[]>([]);
	let loading = $state(true);
	let errorMessage = $state('');
	let operatingId = $state<string | null>(null);
	let markingAll = $state(false);

	// eslint-disable-next-line svelte/prefer-svelte-reactivity -- plain cache that nothing renders from
	const issueRouteCache = new Map<string, string>();

	onMount(async () => {
		await loadNotifications();
	});

	const unreadNotifications = $derived.by(() =>
		notifications
			.filter((item) => !item.is_read)
			.sort((a, b) => new Date(b.created_at).getTime() - new Date(a.created_at).getTime())
	);

	const readNotifications = $derived.by(() =>
		notifications
			.filter((item) => item.is_read)
			.sort((a, b) => new Date(b.created_at).getTime() - new Date(a.created_at).getTime())
	);

	async function loadNotifications() {
		loading = true;
		errorMessage = '';
		const response = await notificationsApi.list();

		if (response.code !== 0) {
			notifications = [];
			errorMessage = response.message;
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
		return timeAgo(dateText);
	}

	function getNotificationTitle(notification: Notification): string {
		// A change notification is titled by its kind: the item's title is in its content.
		if (isChangeKind(notification.type)) {
			return get(t)(TITLE_KEYS[notification.type]);
		}

		// Prefer issue title when available
		if (notification.issue_title) {
			return notification.issue_title;
		}

		if (notification.title.startsWith('notification.')) {
			return get(t)(notification.title);
		}

		switch (notification.type) {
			case 'mentioned':
			case 'mention':
				return get(t)('notification.mentionedTitle');
			default:
				return notification.title;
		}
	}

	// The alert chain writes `<kind>:<argument>` content built from Sylvode values only.
	function alertNotificationContent(content: string): string | null {
		const translate = get(t);
		const alertSeverity = content.match(/^alert_(opened|escalated):([A-Z]+):([\s\S]*)$/);
		if (alertSeverity) {
			const key =
				alertSeverity[1] === 'opened'
					? 'notification.alertOpenedContent'
					: 'notification.alertEscalatedContent';
			return translate(key, {
				values: { severity: alertSeverity[2], title: alertSeverity[3] }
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
			return changeContentText(notification.type, notification.content, get(t));
		}

		if (notification.content.startsWith('issue_assigned:')) {
			const issue = notification.content.substring('issue_assigned:'.length);
			return get(t)('notification.issueAssignedContent', { values: { issue } });
		}

		const alertContent = alertNotificationContent(notification.content);
		if (alertContent) {
			return alertContent;
		}

		if (notification.content.startsWith('approval_requested:')) {
			// `<bot name>|<operation>`, both built by the server.
			const [bot = '', operation = ''] = notification.content
				.substring('approval_requested:'.length)
				.split('|');
			return get(t)('notification.approvalRequestedContent', { values: { bot, operation } });
		}

		if (notification.content.startsWith('mentioned_by:')) {
			// An empty name is "Someone": the server never sends an id here.
			const actor = nameOrSomeone(notification.content.substring('mentioned_by:'.length), get(t));
			return get(t)('notification.mentionedContent', { values: { actor } });
		}

		switch (notification.type) {
			case 'assignment':
				return get(t)('notification.issueAssignedContentFallback');
			case 'mentioned':
			case 'mention':
				return get(t)('notification.mentionedContentFallback');
			default:
				return notification.content;
		}
	}

	async function markRead(id: string) {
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
	}

	async function markAllRead() {
		if (markingAll || unreadNotifications.length === 0) return;
		markingAll = true;

		const response = await notificationsApi.markAllRead();
		markingAll = false;

		if (response.code === 0) {
			toast.success(get(t)('notification.markAllRead'));
			await loadNotifications();
			return;
		}

		toast.error(describeResult(response));
	}

	async function deleteNotification(id: string) {
		operatingId = id;
		const response = await notificationsApi.delete(id);
		operatingId = null;

		if (response.code !== 0) {
			toast.error(describeResult(response));
			return;
		}

		notifications = notifications.filter((item) => item.id !== id);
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

	async function goToIssue(notification: Notification) {
		if (!notification.related_issue_id) {
			return;
		}

		const route = await resolveIssueRoute(notification.related_issue_id);
		if (!route) {
			toast.error(get(t)('notification.cannotLocateIssue'));
			return;
		}

		if (!notification.is_read) {
			await markRead(notification.id);
		}

		// eslint-disable-next-line svelte/no-navigation-without-resolve -- cached in-app issue path
		goto(route);
	}
</script>

<div class="mx-auto max-w-7xl space-y-6">
	<div class="rounded-card border border-line bg-raised p-4 sm:p-5">
		<div class="flex flex-col gap-3 sm:flex-row sm:items-center sm:justify-between">
			<PageHeader
				flush
				title={$t('notification.title')}
				description={$t('notification.unreadReadCount', {
					values: { unread: unreadNotifications.length, read: readNotifications.length }
				})}
				primary={{
					id: 'mark-all-read',
					label: markingAll ? $t('common.processing') : $t('notification.markAllRead'),
					kind: 'primary',
					run: markAllRead,
					disabledReason: markingAll
						? $t('common.processing')
						: unreadNotifications.length === 0
							? $t('notification.nothingUnread')
							: undefined
				}}
			/>
		</div>
	</div>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-8 text-center text-fg-muted">
			<div
				class="mx-auto mb-3 h-6 w-6 animate-spin rounded-full border-2 border-fg border-t-transparent"
			></div>
			{$t('notification.loading')}
		</div>
	{:else if errorMessage}
		<div class="rounded-card border bg-danger-soft p-6 text-center">
			<p class="mb-2 text-support font-medium text-danger">{$t('notification.loadFailed')}</p>
			<p class="mb-4 text-support text-danger">{errorMessage}</p>
			<button
				onclick={loadNotifications}
				class="rounded-control bg-danger-soft px-4 py-2 text-label text-danger"
			>
				{$t('common.retry')}
			</button>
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
	{:else}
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
						<div class="rounded-card border border-line bg-raised p-4 sm:p-5">
							<div class="flex items-start justify-between gap-3">
								<div class="flex min-w-0 gap-3">
									<span class="mt-2 inline-block h-2.5 w-2.5 shrink-0 rounded-full bg-badge"></span>
									<div
										class="inline-flex h-8 w-8 items-center justify-center rounded-control bg-surface text-fg-muted"
									>
										<svg class="h-4 w-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
											<path
												stroke-linecap="round"
												stroke-linejoin="round"
												stroke-width="2"
												d={getNotificationIcon(item.type)}
											></path>
										</svg>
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
								<span class="shrink-0 text-meta text-fg-muted"
									>{formatRelativeTime(item.created_at)}</span
								>
							</div>
							<div class="mt-4 flex flex-wrap gap-2">
								{#if item.related_issue_id}
									<button
										onclick={() => goToIssue(item)}
										class="rounded-control border border-fg bg-raised px-3 py-1.5 text-label text-fg hover:bg-surface"
									>
										{$t('notification.viewIssue')}
									</button>
								{/if}
								<button
									onclick={() => markRead(item.id)}
									disabled={operatingId === item.id}
									class="rounded-control border px-3 py-1.5 text-label text-fg hover:bg-surface disabled:bg-surface disabled:text-fg-muted"
								>
									{operatingId === item.id ? $t('common.processing') : $t('notification.markRead')}
								</button>
								<button
									onclick={() => deleteNotification(item.id)}
									disabled={operatingId === item.id}
									class="rounded-control border px-3 py-1.5 text-label text-danger hover:bg-danger-soft disabled:bg-surface disabled:text-fg-muted"
								>
									{$t('common.delete')}
								</button>
							</div>
						</div>
					{/each}
				</div>
			{/if}
		</section>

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
						<div class="rounded-card border border-line bg-raised p-4 sm:p-5 opacity-80">
							<div class="flex items-start justify-between gap-3">
								<div class="flex min-w-0 gap-3">
									<div
										class="inline-flex h-8 w-8 items-center justify-center rounded-control bg-surface text-fg-muted"
									>
										<svg class="h-4 w-4" fill="none" stroke="currentColor" viewBox="0 0 24 24">
											<path
												stroke-linecap="round"
												stroke-linejoin="round"
												stroke-width="2"
												d={getNotificationIcon(item.type)}
											></path>
										</svg>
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
								<span class="shrink-0 text-meta text-fg-muted"
									>{formatRelativeTime(item.created_at)}</span
								>
							</div>
							<div class="mt-4 flex flex-wrap gap-2">
								{#if item.related_issue_id}
									<button
										onclick={() => goToIssue(item)}
										class="rounded-control border border-fg bg-raised px-3 py-1.5 text-label text-fg hover:bg-surface"
									>
										{$t('notification.viewIssue')}
									</button>
								{/if}
								<button
									onclick={() => deleteNotification(item.id)}
									disabled={operatingId === item.id}
									class="rounded-control border px-3 py-1.5 text-label text-danger hover:bg-danger-soft disabled:bg-surface disabled:text-fg-muted"
								>
									{$t('common.delete')}
								</button>
							</div>
						</div>
					{/each}
				</div>
			{/if}
		</section>
	{/if}
</div>
