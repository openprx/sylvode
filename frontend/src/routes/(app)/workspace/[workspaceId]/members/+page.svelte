<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { agentTypeKey } from '#lib/admin/agent-types.js';
	import BotAccessDialog from '#lib/admin/bot-access/BotAccessDialog.svelte';
	import WriteApprovalDialog from '#lib/admin/write-approval/WriteApprovalDialog.svelte';
	import { accessSummary } from '#lib/admin/bot-access/rules.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { directoryName } from '#lib/people/display.js';
	import { locale, t } from 'svelte-i18n';
	import { page } from '$app/state';
	import { botsApi, type Bot, type CreateBotResponse } from '#lib/api/bots.js';
	import {
		BOT_TRANSPORT_SURFACES,
		isBotTransportSurface,
		surfaceDescriptionKey,
		surfaceLabelKey,
		type BotTransportSurface
	} from '#lib/bots/transport-surfaces.js';
	import { createBotRequest } from '#lib/bots/create-bot-request.js';
	import { membersApi, type WorkspaceMember, type WorkspaceMemberRole } from '#lib/api/members.js';
	import { copyText } from '#lib/clipboard.js';
	import { toast } from '#lib/stores/toast.js';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import { requireRouteParam } from '#lib/utils/route-params.js';
	import Button from '#lib/ui/button/Button.svelte';
	import BotIcon from '#lib/components/BotIcon.svelte';
	import Input from '#lib/components/Input.svelte';
	import { FieldErrors, focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import Modal from '#lib/components/Modal.svelte';
	import ManagedNotice from '#lib/project/connection/ManagedNotice.svelte';
	import { managedBotIds, managedLock, parseManagedBy } from '#lib/project/connection/managed.js';

	type EditableRole = Exclude<WorkspaceMemberRole, 'owner'>;
	type BotPermission = 'read' | 'write' | 'admin';

	interface SearchUser {
		id: string;
		email: string;
		name: string;
	}

	const workspaceId = requireRouteParam(page.params.workspaceId, 'workspaceId');
	const botPermissionOptions: BotPermission[] = ['read', 'write', 'admin'];

	let loading = $state(true);
	let removingMemberId = $state<string | null>(null);
	let changingRoleMemberId = $state<string | null>(null);
	let addingUserId = $state<string | null>(null);
	let searchingUsers = $state(false);

	let members = $state<WorkspaceMember[]>([]);
	let showInviteModal = $state(false);
	let selectedRole = $state<EditableRole>('member');
	let searchKeyword = $state('');
	let searchResults = $state<SearchUser[]>([]);

	let botsLoading = $state(true);
	let creatingToken = $state(false);
	let revokingBotId = $state<string | null>(null);
	let showCreateTokenModal = $state(false);
	let showCreatedTokenModal = $state(false);
	let tokenName = $state('');
	let tokenExpiresAt = $state('');
	let tokenPermissions = $state<BotPermission[]>(['read']);
	// Deliberately no default: a token works on exactly one surface, and silently picking one
	// is how every token created here used to end up usable for the REST API only.
	let tokenSurface = $state<BotTransportSurface | ''>('');
	let showCustomSurfaces = $state(false);
	let bots = $state<Bot[]>([]);

	interface BotGoalPreset {
		id: 'mcp' | 'cli' | 'rest';
		surface: BotTransportSurface;
		recommendedPermissions: BotPermission[];
	}

	const BOT_GOAL_PRESETS: readonly BotGoalPreset[] = [
		{ id: 'mcp', surface: 'mcp_http', recommendedPermissions: ['read', 'write'] },
		{ id: 'cli', surface: 'cli', recommendedPermissions: ['read', 'write'] },
		{ id: 'rest', surface: 'rest', recommendedPermissions: ['read'] }
	];
	let createdToken = $state<CreateBotResponse | null>(null);
	let showAccessDialog = $state(false);
	let accessBot = $state<Bot | null>(null);
	let showApprovalDialog = $state(false);
	let approvalBot = $state<Bot | null>(null);

	/** Bots a project connection manages: their token and seat are changed on the project. */
	const managedBots = $derived(managedBotIds(bots));
	/** A managed bot's member row cannot be removed here: it leaves with its last connection. */
	const memberLock = (userId: string) =>
		managedLock(managedBots.has(userId) ? { kind: 'project_connection', projects: [] } : null);
	const memberIds = $derived(new Set(members.map((member) => member.user_id)));

	onMount(async () => {
		await Promise.all([loadMembers(), loadBots()]);
	});

	async function loadMembers(silent = false) {
		if (!silent) loading = true;
		const response = await membersApi.list(workspaceId);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else if (response.data) {
			members = response.data.items ?? [];
		}
		if (!silent) loading = false;
	}

	async function loadBots(silent = false) {
		if (!silent) botsLoading = true;
		const response = await botsApi.list(workspaceId);
		if (response.code !== 0) {
			toast.error(describeResult(response));
			if (!silent) bots = [];
		} else {
			bots = response.data ?? [];
		}
		if (!silent) botsLoading = false;
	}

	async function searchInternalUsers() {
		searchingUsers = true;
		const response = await membersApi.searchUsers(workspaceId, {
			search: searchKeyword.trim(),
			limit: 20
		});
		if (response.code !== 0) {
			toast.error(describeResult(response));
			searchResults = [];
		} else {
			searchResults = response.data?.items ?? [];
		}
		searchingUsers = false;
	}

	async function addInternalUser(userId: string) {
		if (addingUserId !== null) return;
		addingUserId = userId;
		const response = await membersApi.add(workspaceId, {
			user_id: userId,
			role: selectedRole
		});

		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)('members.addSuccess'));
			await loadMembers(true);
		}

		addingUserId = null;
	}

	async function removeMember(member: WorkspaceMember) {
		const name = directoryName(member, get(t));
		if (
			!(await confirmAction({
				tone: 'destructive',
				title: get(t)('members.removeTitle', { values: { name } }),
				body: get(t)('members.removeBody', { values: { name } }),
				confirmLabel: get(t)('members.removeAction', { values: { name } })
			}))
		) {
			return;
		}

		removingMemberId = member.user_id;
		const response = await membersApi.remove(workspaceId, member.user_id);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)('members.removeSuccess'));
			await loadMembers(true);
		}
		removingMemberId = null;
	}

	async function changeRole(
		member: WorkspaceMember,
		nextRole: WorkspaceMemberRole,
		selectEl: HTMLSelectElement
	) {
		if (member.role === nextRole || nextRole === 'owner') {
			selectEl.value = member.role;
			return;
		}

		const roleValues = {
			values: { email: member.email, role: get(t)(`roles.${nextRole}`) }
		};
		if (
			!(await confirmAction({
				tone: 'neutral',
				title: get(t)('members.changeRoleTitle', roleValues),
				body: get(t)('members.changeRoleBody', roleValues),
				confirmLabel: get(t)('members.changeRoleAction', roleValues)
			}))
		) {
			selectEl.value = member.role;
			return;
		}

		changingRoleMemberId = member.user_id;
		const response = await membersApi.updateRole(workspaceId, member.user_id, nextRole);

		if (response.code !== 0) {
			selectEl.value = member.role;
			toast.error(
				get(t)('members.changeRoleFailed', { values: { message: describeResult(response) } })
			);
		} else {
			toast.success(get(t)('members.changeRoleSuccess'));
			await loadMembers(true);
		}
		changingRoleMemberId = null;
	}

	function formatDate(dateText: string | null | undefined): string {
		if (!dateText) return '-';
		const parsed = new Date(dateText);
		if (Number.isNaN(parsed.getTime())) return '-';
		return parsed.toLocaleString($locale === 'en' ? 'en-US' : 'zh-CN', {
			year: 'numeric',
			month: '2-digit',
			day: '2-digit',
			hour: '2-digit',
			minute: '2-digit'
		});
	}

	function isBotMember(member: WorkspaceMember): boolean {
		return member.entity_type === 'bot';
	}

	function getBotRoleLabel(member: WorkspaceMember): string {
		const botLabel = $t('admin.botBadge');
		const key = agentTypeKey(member.agent_type);
		return key ? `${botLabel} (${$t(key)})` : botLabel;
	}

	const tokenErrors = new FieldErrors<'name' | 'surface'>();

	function openCreateTokenModal() {
		tokenErrors.clear();
		tokenName = '';
		tokenExpiresAt = '';
		tokenPermissions = ['read'];
		tokenSurface = '';
		showCustomSurfaces = false;
		showCreateTokenModal = true;
	}

	function pickGoalPreset(preset: BotGoalPreset) {
		tokenSurface = preset.surface;
		tokenPermissions = [...preset.recommendedPermissions];
		tokenErrors.clear('surface');
	}

	function togglePermission(permission: BotPermission) {
		if (tokenPermissions.includes(permission)) {
			if (tokenPermissions.length === 1) return;
			tokenPermissions = tokenPermissions.filter((value) => value !== permission);
			return;
		}
		tokenPermissions = [...tokenPermissions, permission];
	}

	function buildExpiresAt(dateInput: string): string | undefined {
		if (!dateInput) return undefined;
		const parsed = new Date(`${dateInput}T23:59:59`);
		if (Number.isNaN(parsed.getTime())) return undefined;
		return parsed.toISOString();
	}

	async function createToken() {
		if (creatingToken) return;
		const built = createBotRequest({
			name: tokenName,
			permissions: tokenPermissions,
			surface: tokenSurface,
			expiresAt: buildExpiresAt(tokenExpiresAt)
		});
		if (!built.ok) {
			tokenErrors.clear();
			tokenErrors.set(
				built.errorKey === 'members.tokenNameRequired' ? 'name' : 'surface',
				get(t)(built.errorKey)
			);
			void focusFirstInvalid();
			return;
		}

		creatingToken = true;
		const response = await botsApi.create(workspaceId, built.request);

		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else if (response.data) {
			createdToken = response.data;
			showCreateTokenModal = false;
			showCreatedTokenModal = true;
			toast.success(get(t)('members.createTokenSuccess'));
			await loadBots(true);
		}

		creatingToken = false;
	}

	function openApproval(bot: Bot) {
		approvalBot = bot;
		showApprovalDialog = true;
	}

	function openAccess(bot: Bot) {
		accessBot = bot;
		showAccessDialog = true;
	}

	async function revokeToken(bot: Bot) {
		const nameValues = { values: { name: bot.name } };
		if (
			!(await confirmAction({
				tone: 'destructive',
				title: get(t)('members.revokeTitle', nameValues),
				body: get(t)('members.revokeBody'),
				confirmLabel: get(t)('members.revokeAction', nameValues)
			}))
		) {
			return;
		}

		revokingBotId = bot.id;
		const response = await botsApi.revoke(workspaceId, bot.id);
		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			toast.success(get(t)('members.revokeSuccess'));
			await loadBots(true);
		}
		revokingBotId = null;
	}

	async function copyCreatedToken() {
		if (!createdToken?.token) return;
		if (await copyText(createdToken.token)) toast.success(get(t)('members.copyTokenSuccess'));
		else toast.error(get(t)('members.copyTokenFailed'));
	}

	const setupSnippet = $derived.by((): { labelKey: string; code: string } | null => {
		if (!createdToken) return null;
		const origin =
			typeof window !== 'undefined' && window.location?.origin
				? window.location.origin
				: 'https://your-sylvode.example';
		const token = createdToken.token;
		const surface = createdToken.transport_surface;
		if (surface === 'mcp_http' || surface === 'mcp_sse' || surface === 'mcp_stdio') {
			const mcpEndpoint = surface === 'mcp_sse' ? `${origin}/mcp/sse` : `${origin}/mcp`;
			return {
				labelKey: 'uxP4.botWizard.snippetMcpLabel',
				code: JSON.stringify(
					{
						mcpServers: {
							sylvode: {
								url: mcpEndpoint,
								headers: {
									Authorization: `Bearer ${token}`
								}
							}
						}
					},
					null,
					2
				)
			};
		}
		if (surface === 'cli' || surface === 'cli_tools_call') {
			return {
				labelKey: 'uxP4.botWizard.snippetCliLabel',
				code: `export SYLVODE_URL="${origin}"\nexport SYLVODE_TOKEN="${token}"\nsylvode whoami`
			};
		}
		return {
			labelKey: 'uxP4.botWizard.snippetRestLabel',
			code: `curl -sS "${origin}/api/v1/workspaces/${workspaceId}/projects" \\\n  -H "Authorization: Bearer ${token}"`
		};
	});

	async function copySetupSnippet() {
		if (!setupSnippet) return;
		if (await copyText(setupSnippet.code)) toast.success(get(t)('uxP4.botWizard.snippetCopied'));
		else toast.error(get(t)('members.copyTokenFailed'));
	}

	function closeCreatedTokenModal() {
		showCreatedTokenModal = false;
		createdToken = null;
	}

	function getPermissionClass(permission: string): string {
		if (permission === 'admin') {
			return 'bg-danger-soft text-danger';
		}
		if (permission === 'write') {
			return 'bg-warning-soft text-warning';
		}
		return 'bg-surface text-fg';
	}

	/** A surface the server reports but this client does not know is shown verbatim. */
	function getSurfaceLabel(surface: string): string {
		return isBotTransportSurface(surface) ? $t(surfaceLabelKey(surface)) : surface;
	}

	function getSurfaceDescription(surface: string): string {
		return isBotTransportSurface(surface) ? $t(surfaceDescriptionKey(surface)) : '';
	}

	function getPermissionLabel(permission: string): string {
		const normalized = permission.toLowerCase();
		if (normalized === 'admin' || normalized === 'write' || normalized === 'read') {
			return $t(`members.permission.${normalized}`);
		}
		return permission;
	}
</script>

<div class="mx-auto max-w-7xl space-y-6">
	<PageHeader
		flush
		title={$t('members.title')}
		description={$t('members.subtitle')}
		primary={{
			id: 'invite',
			label: $t('members.addInternalUser'),
			kind: 'primary',
			run: () => {
				showInviteModal = true;
			}
		}}
	/>

	<div class="rounded-card border border-line bg-surface p-4 text-support text-fg">
		{$t('members.roleDescription')}
	</div>

	{#if loading}
		<div class="rounded-card border border-line bg-raised p-6 text-fg-muted">
			{$t('common.loading')}
		</div>
	{:else if members.length === 0}
		<div class="rounded-card border border-line bg-raised p-10 text-center text-fg-muted">
			{$t('members.empty')}
		</div>
	{:else}
		<div class="overflow-hidden rounded-card border border-line bg-raised">
			<div class="overflow-x-auto">
				<table class="min-w-full divide-y divide-line">
					<thead class="bg-nav">
						<tr>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('members.member')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('admin.email')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('admin.role')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('members.joinedAt')}</th
							>
							<th class="px-4 py-3 text-right text-meta font-medium text-fg-muted"
								>{$t('common.actions')}</th
							>
						</tr>
					</thead>
					<tbody class="divide-y divide-line bg-raised">
						{#each members as member (member.user_id)}
							{@const lock = memberLock(member.user_id)}
							<tr>
								<td class="px-4 py-3 text-support font-medium text-fg">
									<div class="flex items-center gap-1.5">
										{#if isBotMember(member)}
											<BotIcon class="h-4 w-4 text-fg-muted" title={$t('admin.botBadge')} />
										{/if}
										<span>{directoryName(member, $t)}</span>
									</div>
								</td>
								<td class="px-4 py-3 text-support text-fg-muted">
									{isBotMember(member) ? $t('uxP4.members.botAccount') : member.email || '-'}
								</td>
								<td class="px-4 py-3 text-support text-fg-muted">
									{#if isBotMember(member)}
										<span
											class="inline-flex rounded-full bg-surface px-2.5 py-1 text-meta font-medium text-fg"
										>
											{getBotRoleLabel(member)}
										</span>
									{:else}
										<select
											value={member.role}
											disabled={member.role === 'owner' || changingRoleMemberId === member.user_id}
											onchange={(event) => {
												const target = event.currentTarget as HTMLSelectElement;
												void changeRole(member, target.value as WorkspaceMemberRole, target);
											}}
											class="rounded-control border border-input bg-field px-2 py-1 text-label text-fg disabled:cursor-not-allowed disabled:bg-surface"
										>
											<option value="owner">{$t('roles.owner')}</option>
											<option value="admin">{$t('roles.admin')}</option>
											<option value="member">{$t('roles.member')}</option>
										</select>
									{/if}
								</td>
								<td class="px-4 py-3 text-support text-fg-muted">{formatDate(member.joined_at)}</td>
								<td class="px-4 py-3 text-right">
									<Button
										variant="danger-quiet"
										size="sm"
										disabled={member.role === 'owner' || lock.disabled}
										title={lock.reasonKey ? $t(lock.reasonKey) : undefined}
										loading={removingMemberId === member.user_id}
										onclick={() => removeMember(member)}
									>
										{$t('members.remove')}
									</Button>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		</div>
	{/if}

	<div class="overflow-hidden rounded-card border border-line bg-raised">
		<div
			class="flex flex-col gap-3 border-b border-line p-4 sm:flex-row sm:items-center sm:justify-between"
		>
			<div>
				<h2 class="text-subhead font-semibold text-fg">
					{$t('members.apiTokensTitle')}
				</h2>
				<p class="mt-1 text-support text-fg-muted">
					{$t('members.apiTokensSubtitle')}
				</p>
			</div>
			<Button variant="primary" size="sm" onclick={openCreateTokenModal}
				>{$t('members.createToken')}</Button
			>
		</div>

		{#if botsLoading}
			<div class="p-6 text-support text-fg-muted">{$t('common.loading')}</div>
		{:else if bots.length === 0}
			<div class="p-10 text-center text-support text-fg-muted">
				{$t('members.apiTokensEmpty')}
			</div>
		{:else}
			<div class="overflow-x-auto">
				<table class="min-w-full divide-y divide-line">
					<thead class="bg-nav">
						<tr>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('members.tokenName')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('members.tokenPrefix')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('members.transportSurfaceColumn')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('members.permissions')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('botAccess.column')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('common.status')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('members.lastUsedAt')}</th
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
						{#each bots as bot (bot.id)}
							{@const botLock = managedLock(parseManagedBy(bot.managed_by))}
							{@const botLockTitle = botLock.reasonKey ? $t(botLock.reasonKey) : undefined}
							<tr>
								<td class="px-4 py-3 text-support font-medium text-fg">
									<div>{bot.name}</div>
									{#if parseManagedBy(bot.managed_by)}
										{@const managed = parseManagedBy(bot.managed_by)}
										{#if managed}
											<div class="mt-1"><ManagedNotice {workspaceId} managedBy={managed} /></div>
										{/if}
									{/if}
								</td>
								<td class="px-4 py-3 text-support font-mono text-fg-muted">{bot.token_prefix}</td>
								<td class="px-4 py-3 text-support text-fg-muted">
									<span
										class="inline-flex rounded-full bg-surface px-2.5 py-1 text-meta font-medium text-fg"
										title={getSurfaceDescription(bot.transport_surface)}
										data-testid="bot-transport-surface"
										data-surface={bot.transport_surface}
									>
										{getSurfaceLabel(bot.transport_surface)}
									</span>
								</td>
								<td class="px-4 py-3 text-support text-fg-muted">
									<div class="flex flex-wrap gap-1.5">
										{#if bot.permissions.length === 0}
											<span>-</span>
										{:else}
											{#each bot.permissions as permission, index (index)}
												<span
													class={`inline-flex rounded-full px-2.5 py-1 text-meta font-medium ${getPermissionClass(permission)}`}
												>
													{getPermissionLabel(permission)}
												</span>
											{/each}
										{/if}
									</div>
								</td>
								<td
									class="px-4 py-3 text-support text-fg-muted"
									data-testid="bot-project-scope"
									data-scope={bot.project_scope ?? 'workspace'}
								>
									{accessSummary(bot, managedBots.has(bot.id), $t, $locale)}
								</td>
								<td class="px-4 py-3 text-support">
									{#if bot.is_active}
										<span
											class="inline-flex rounded-full bg-success-soft px-2.5 py-1 text-meta font-medium text-success"
										>
											{$t('members.tokenStatus.active')}
										</span>
									{:else}
										<span
											class="inline-flex rounded-full bg-surface px-2.5 py-1 text-meta font-medium text-fg"
										>
											{$t('members.tokenStatus.disabled')}
										</span>
									{/if}
								</td>
								<td class="px-4 py-3 text-support text-fg-muted">{formatDate(bot.last_used_at)}</td>
								<td class="px-4 py-3 text-support text-fg-muted">{formatDate(bot.created_at)}</td>
								<td class="px-4 py-3 text-right">
									<div class="inline-flex items-center justify-end gap-1.5 whitespace-nowrap">
										<Button
											variant="secondary"
											size="sm"
											disabled={botLock.disabled}
											title={botLockTitle}
											data-testid="bot-access-open"
											onclick={() => openAccess(bot)}
										>
											{$t('botAccess.button')}
										</Button>
										<Button
											variant="secondary"
											size="sm"
											disabled={!bot.is_active}
											data-testid="write-approval-open"
											onclick={() => openApproval(bot)}
										>
											{$t('writeApproval.button')}
										</Button>
										<Button
											variant="danger-quiet"
											size="sm"
											disabled={!bot.is_active || botLock.disabled}
											title={botLockTitle}
											loading={revokingBotId === bot.id}
											onclick={() => revokeToken(bot)}
										>
											{$t('members.revoke')}
										</Button>
									</div>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}
	</div>
</div>

<Modal bind:open={showInviteModal} title={$t('members.addInternalUser')}>
	<div class="space-y-4">
		<form
			onsubmit={(event) => {
				event.preventDefault();
				searchInternalUsers();
			}}
			class="grid grid-cols-1 gap-3 sm:grid-cols-[1fr_auto]"
		>
			<Input
				type="search"
				label={$t('members.usernameOrEmail')}
				bind:value={searchKeyword}
				placeholder={$t('members.usernameOrEmailPlaceholder')}
			/>
			<div class="flex items-end">
				<Button variant="primary" type="submit" loading={searchingUsers}
					>{$t('common.search')}</Button
				>
			</div>
		</form>

		<div>
			<label class="mb-1 block text-support font-medium text-fg" for="inviteRole"
				>{$t('admin.role')}</label
			>
			<select
				id="inviteRole"
				bind:value={selectedRole}
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="member">{$t('roles.member')}</option>
				<option value="admin">{$t('roles.admin')}</option>
			</select>
		</div>

		<div class="max-h-72 space-y-2 overflow-y-auto rounded-control border border-line p-2">
			{#if searchingUsers}
				<p class="p-2 text-support text-fg-muted">{$t('search.searching')}</p>
			{:else if searchResults.length === 0}
				<p class="p-2 text-support text-fg-muted">
					{$t('members.noSearchResults')}
				</p>
			{:else}
				{#each searchResults as user (user.id)}
					<div class="flex items-center justify-between rounded-row px-2 py-2 hover:bg-surface">
						<div>
							<p class="text-support font-medium text-fg">{user.name}</p>
							<p class="text-meta text-fg-muted">{user.email}</p>
						</div>
						{#if memberIds.has(user.id)}
							<Button size="sm" variant="secondary" disabled>{$t('members.added')}</Button>
						{:else}
							<Button
								variant="primary"
								size="sm"
								loading={addingUserId === user.id}
								onclick={() => addInternalUser(user.id)}
							>
								{$t('uxGuardrails.members.addAction')}
							</Button>
						{/if}
					</div>
				{/each}
			{/if}
		</div>

		<div class="flex justify-end gap-2 pt-2">
			<Button variant="secondary" onclick={() => (showInviteModal = false)}
				>{$t('common.close')}</Button
			>
		</div>
	</div>
</Modal>

<Modal bind:open={showCreateTokenModal} title={$t('members.createToken')} maxWidthClass="max-w-2xl">
	<form
		novalidate
		onsubmit={(event) => {
			event.preventDefault();
			createToken();
		}}
		class="space-y-4"
	>
		<Input
			label={$t('members.tokenName')}
			placeholder={$t('members.tokenNamePlaceholder')}
			bind:value={tokenName}
			error={tokenErrors.get('name')}
			oninput={() => tokenErrors.clear('name')}
			required
		/>

		<fieldset
			aria-describedby={tokenErrors.get('surface')
				? 'tokenSurfaceHint tokenSurfaceError'
				: 'tokenSurfaceHint'}
		>
			<legend class="mb-1 block text-support font-medium text-fg">
				{$t('uxP4.botWizard.goalLegend')}
				<span class="text-danger" aria-hidden="true">*</span>
			</legend>
			<p id="tokenSurfaceHint" class="mb-2 text-meta text-fg-muted">
				{$t('uxP4.botWizard.goalHint')}
			</p>
			<div class="grid grid-cols-1 gap-2 sm:grid-cols-3" data-testid="bot-goal-cards">
				{#each BOT_GOAL_PRESETS as preset (preset.id)}
					{@const active = tokenSurface === preset.surface}
					<button
						type="button"
						data-bot-goal={preset.id}
						aria-pressed={active}
						onclick={() => pickGoalPreset(preset)}
						class="flex flex-col items-start gap-1 rounded-control border p-3 text-left transition-colors {active
							? 'border-fg bg-surface'
							: 'border-input bg-field hover:bg-surface'}"
					>
						<div class="flex w-full items-center justify-between gap-2">
							<span class="text-support font-semibold text-fg">
								{$t(`uxP4.botWizard.goals.${preset.id}.title`)}
							</span>
							<span class="rounded-full bg-raised px-2 py-0.5 text-meta font-medium text-fg-muted">
								{$t(`uxP4.botWizard.goals.${preset.id}.badge`)}
							</span>
						</div>
						<span class="text-meta text-fg-muted">
							{$t(`uxP4.botWizard.goals.${preset.id}.description`)}
						</span>
					</button>
				{/each}
			</div>

			<div class="mt-3">
				<button
					type="button"
					class="text-meta font-medium text-fg-muted underline underline-offset-2 hover:text-fg"
					aria-expanded={showCustomSurfaces}
					onclick={() => (showCustomSurfaces = !showCustomSurfaces)}
				>
					{$t('uxP4.botWizard.customToggle')}
				</button>
			</div>

			{#if showCustomSurfaces}
				<fieldset class="mt-2 space-y-2">
					<legend class="mb-1 block text-support font-medium text-fg">
						{$t('members.transportSurface')}
					</legend>
					{#each BOT_TRANSPORT_SURFACES as surface (surface)}
						<label
							class="flex cursor-pointer items-start gap-3 rounded-control border px-3 py-2 text-support {tokenSurface ===
							surface
								? 'border-fg bg-surface'
								: 'border-input bg-field'}"
						>
							<!-- eslint-disable-next-line svelte/no-unused-svelte-ignore -- svelte-check reports it; eslint cannot see that diagnostic -->
							<!-- svelte-ignore a11y_role_supports_aria_props_implicit -->
							<input
								type="radio"
								name="tokenSurface"
								value={surface}
								bind:group={tokenSurface}
								required
								onchange={() => tokenErrors.clear('surface')}
								aria-invalid={tokenErrors.get('surface') && surface === BOT_TRANSPORT_SURFACES[0]
									? 'true'
									: undefined}
								aria-describedby={`tokenSurface-${surface}-description`}
								class="mt-0.5 h-4 w-4 border-input accent-primary"
							/>
							<span>
								<span class="block font-medium text-fg">{$t(surfaceLabelKey(surface))}</span>
								<span
									id={`tokenSurface-${surface}-description`}
									class="block text-meta text-fg-muted">{$t(surfaceDescriptionKey(surface))}</span
								>
							</span>
						</label>
					{/each}
				</fieldset>
			{/if}
			{#if tokenErrors.get('surface')}
				<p id="tokenSurfaceError" class="mt-2 text-support text-danger">
					{tokenErrors.get('surface')}
				</p>
			{/if}
		</fieldset>

		<div>
			<p class="mb-2 block text-support font-medium text-fg">
				{$t('members.permissions')}
			</p>
			<div class="flex flex-wrap gap-2">
				{#each botPermissionOptions as permission, index (index)}
					<label
						class="inline-flex items-center gap-2 rounded-control border border-input bg-field px-3 py-1.5 text-support text-fg"
					>
						<input
							type="checkbox"
							checked={tokenPermissions.includes(permission)}
							onchange={() => togglePermission(permission)}
							class="h-4 w-4 rounded border-input accent-primary"
						/>
						<span>{$t(`members.permission.${permission}`)}</span>
					</label>
				{/each}
			</div>
		</div>

		<div>
			<label class="mb-1 block text-support font-medium text-fg" for="tokenExpiresAt"
				>{$t('members.expiresAt')}</label
			>
			<input
				id="tokenExpiresAt"
				type="date"
				bind:value={tokenExpiresAt}
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			/>
			<p class="mt-1 text-meta text-fg-muted">{$t('members.expiresAtHint')}</p>
		</div>

		<div class="flex justify-end gap-2 pt-2">
			<Button variant="secondary" onclick={() => (showCreateTokenModal = false)}
				>{$t('common.cancel')}</Button
			>

			<Button variant="primary" type="submit" loading={creatingToken}
				>{$t('members.createToken')}</Button
			>
		</div>
	</form>
</Modal>

<Modal
	bind:open={showCreatedTokenModal}
	title={$t('members.tokenCreatedTitle')}
	maxWidthClass="max-w-2xl"
	onclose={closeCreatedTokenModal}
>
	{#if createdToken}
		<div class="space-y-4">
			<div class="rounded-control border bg-warning-soft p-3 text-support text-warning">
				{$t('members.tokenCreatedHint')}
			</div>

			<div
				class="rounded-control border bg-surface p-3 text-support text-fg"
				data-testid="created-token-surface"
			>
				<p class="font-medium">
					{$t('members.tokenWorksOn', {
						values: { surface: getSurfaceLabel(createdToken.transport_surface) }
					})}
				</p>
				<p class="mt-1 text-meta">{getSurfaceDescription(createdToken.transport_surface)}</p>
				<p class="mt-1 text-meta">{$t('members.tokenWorksOnlyThere')}</p>
			</div>

			<div>
				<p class="mb-1 text-support font-medium text-fg">
					{$t('members.fullToken')}
				</p>
				<code
					class="block rounded-control bg-surface p-3 text-meta sm:text-support text-fg break-all"
					>{createdToken.token}</code
				>
			</div>

			{#if setupSnippet}
				<div
					class="space-y-2 rounded-control border border-line bg-surface p-3"
					data-testid="created-token-snippet"
				>
					<div class="flex items-center justify-between gap-2">
						<div>
							<p class="text-support font-medium text-fg">
								{$t('uxP4.botWizard.snippetTitle')} · {$t(setupSnippet.labelKey)}
							</p>
							<p class="text-meta text-fg-muted">{$t('uxP4.botWizard.snippetHint')}</p>
						</div>
						<Button variant="secondary" size="sm" onclick={copySetupSnippet}>
							{$t('uxP4.botWizard.copySnippet')}
						</Button>
					</div>
					<pre
						class="overflow-x-auto rounded-control border border-line bg-raised p-3 font-mono text-meta text-fg">{setupSnippet.code}</pre>
				</div>
			{/if}

			<div class="grid grid-cols-1 gap-3 sm:grid-cols-2">
				<div>
					<p class="text-meta text-fg-muted">{$t('members.tokenPrefix')}</p>
					<p class="text-support font-mono text-fg">
						{createdToken.token_prefix}
					</p>
				</div>
				<div>
					<p class="text-meta text-fg-muted">{$t('common.createdAt')}</p>
					<p class="text-support text-fg">
						{formatDate(createdToken.created_at)}
					</p>
				</div>
			</div>

			<div class="flex justify-end gap-2 pt-2">
				<Button variant="secondary" onclick={closeCreatedTokenModal}>{$t('common.close')}</Button>
				<Button variant="primary" onclick={copyCreatedToken}>{$t('members.copyToken')}</Button>
			</div>
		</div>
	{/if}
</Modal>

<BotAccessDialog bind:open={showAccessDialog} {workspaceId} bot={accessBot} onsaved={loadBots} />
<WriteApprovalDialog bind:open={showApprovalDialog} {workspaceId} bot={approvalBot} />
