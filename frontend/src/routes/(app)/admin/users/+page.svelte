<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import { goto } from '$app/navigation';
	import { authApi } from '#lib/api/auth.js';
	import { adminApi, type AdminUser } from '#lib/api/admin.js';
	import { toast } from '#lib/stores/toast.js';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import { isAdminUser } from '#lib/utils/auth.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Segmented from '#lib/ui/segmented/Segmented.svelte';
	import Skeleton from '#lib/ui/skeleton/Skeleton.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import Input from '#lib/components/Input.svelte';
	import { FieldErrors, focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import { AGENT_TYPES, agentTypeKey, type AgentType } from '#lib/admin/agent-types.js';
	import BotIcon from '#lib/components/BotIcon.svelte';
	import Modal from '#lib/components/Modal.svelte';

	interface ManagedUser extends AdminUser {
		role: 'admin' | 'user';
		status: 'active' | 'disabled';
	}

	let users = $state<ManagedUser[]>([]);
	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let creating = $state(false);
	let keyword = $state('');
	let entityFilter = $state<'all' | 'human' | 'bot'>('all');
	let roleFilter = $state<'all' | 'admin' | 'user'>('all');
	let statusFilter = $state<'all' | 'active' | 'disabled'>('all');
	let actionLoadingUserId = $state<string | null>(null);

	const entityFilterOptions = $derived([
		{ value: 'all' as const, label: $t('uxGuardrails.admin.entityAll') },
		{ value: 'human' as const, label: $t('uxGuardrails.admin.entityHumans') },
		{ value: 'bot' as const, label: $t('uxGuardrails.admin.entityBots') }
	]);

	let showCreateModal = $state(false);
	let createForm = $state({ email: '', password: '', name: '' });
	type EntityType = 'human' | 'bot';
	let entityType = $state<EntityType>('human');
	let agentType = $state<AgentType>('runner');

	let showEditModal = $state(false);
	let editSaving = $state(false);
	let editingUserId = $state<string | null>(null);
	let editForm = $state({ name: '', email: '', role: 'user' as 'admin' | 'user' });

	let showPasswordModal = $state(false);
	let passwordSaving = $state(false);
	let passwordUser = $state<ManagedUser | null>(null);
	let passwordForm = $state({ newPassword: '', confirmPassword: '' });

	onMount(async () => {
		const meResponse = await authApi.me();
		if (meResponse.code !== 0 || !isAdminUser(meResponse.data?.user ?? null)) {
			toast.error(get(t)('admin.usersAdminOnly'));
			goto(resolve('/(app)/workspace'));
			return;
		}

		await loadUsers();
		if (page.url.searchParams.get('create') === '1') {
			openCreateModal();
		}
	});

	async function loadUsers() {
		loading = true;
		loadError = null;
		const usersResponse = await adminApi.listUsers();
		if (usersResponse.code !== 0 || !usersResponse.data) {
			const msg = describeResult(usersResponse, get(t)('admin.loadUsersFailed'));
			loadError = msg;
			toast.error(msg);
			loading = false;
			return;
		}

		users = (usersResponse.data.items || []).map(mapUser);
		loading = false;
	}

	function mapUser(user: AdminUser): ManagedUser {
		return {
			...user,
			role: user.role === 'admin' ? 'admin' : 'user',
			status: user.is_active === false ? 'disabled' : 'active'
		};
	}

	const filteredUsers = $derived.by(() => {
		const q = keyword.trim().toLowerCase();
		return users.filter((user) => {
			const queryMatched =
				!q ||
				user.name.toLowerCase().includes(q) ||
				user.email.toLowerCase().includes(q) ||
				user.id.toLowerCase().includes(q);
			const entityMatched =
				entityFilter === 'all' || (entityFilter === 'bot' ? isBot(user) : !isBot(user));
			const roleMatched = roleFilter === 'all' || user.role === roleFilter;
			const statusMatched = statusFilter === 'all' || user.status === statusFilter;
			return queryMatched && entityMatched && roleMatched && statusMatched;
		});
	});

	const createErrors = new FieldErrors<'email' | 'password' | 'name'>();
	const editErrors = new FieldErrors<'name' | 'email'>();
	const passwordErrors = new FieldErrors<'newPassword' | 'confirmPassword'>();

	function required(field: string): string {
		return get(t)('forms.fieldRequired', { values: { field } });
	}

	async function handleCreateUser() {
		if (creating) return;
		createErrors.clear();
		if (!createForm.email.trim()) createErrors.set('email', required(get(t)('admin.email')));
		if (entityType === 'human') {
			if (!createForm.password.trim()) {
				createErrors.set('password', required(get(t)('auth.password')));
			} else if (createForm.password.trim().length < 8) {
				createErrors.set('password', get(t)('settings.passwordLength'));
			}
		}
		if (!createForm.name.trim()) createErrors.set('name', required(get(t)('admin.name')));
		if (createErrors.any) {
			void focusFirstInvalid();
			return;
		}
		creating = true;
		const body: {
			name: string;
			email: string;
			password?: string;
			entity_type: EntityType;
			agent_type?: AgentType;
		} = {
			name: createForm.name.trim(),
			email: createForm.email.trim(),
			entity_type: entityType
		};
		if (entityType === 'human') {
			body.password = createForm.password;
		} else {
			body.agent_type = agentType;
		}
		const response = await adminApi.createUser(body);

		if (response.code !== 0) {
			toast.error(describeResult(response));
		} else {
			showCreateModal = false;
			createForm = { email: '', password: '', name: '' };
			entityType = 'human';
			agentType = 'runner';
			await loadUsers();
			toast.success(get(t)('admin.userCreated'));
		}

		creating = false;
	}

	function openEditUser(user: ManagedUser) {
		editErrors.clear();
		editingUserId = user.id;
		editForm = {
			name: user.name,
			email: user.email,
			role: user.role
		};
		showEditModal = true;
	}

	async function saveUserProfile() {
		if (!editingUserId || editSaving) return;

		const name = editForm.name.trim();
		const email = editForm.email.trim().toLowerCase();
		editErrors.clear();
		if (!name) editErrors.set('name', required(get(t)('admin.name')));
		if (!email) editErrors.set('email', required(get(t)('admin.email')));
		if (editErrors.any) {
			void focusFirstInvalid();
			return;
		}

		editSaving = true;
		const result = await adminApi.updateUser(editingUserId, {
			name,
			email,
			role: editForm.role
		});

		if (result.code !== 0) {
			toast.error(describeResult(result));
		} else {
			showEditModal = false;
			editingUserId = null;
			await loadUsers();
			toast.success(get(t)('admin.userUpdated'));
		}
		editSaving = false;
	}

	function openResetPassword(user: ManagedUser) {
		passwordErrors.clear();
		passwordUser = user;
		passwordForm = { newPassword: '', confirmPassword: '' };
		showPasswordModal = true;
	}

	async function savePassword() {
		if (!passwordUser || passwordSaving) return;

		const newPassword = passwordForm.newPassword;
		const confirmPassword = passwordForm.confirmPassword;
		passwordErrors.clear();
		if (newPassword.length < 8) {
			passwordErrors.set('newPassword', get(t)('settings.passwordLength'));
		} else if (newPassword !== confirmPassword) {
			passwordErrors.set('confirmPassword', get(t)('settings.passwordMismatch'));
		}
		if (passwordErrors.any) {
			void focusFirstInvalid();
			return;
		}

		passwordSaving = true;
		const result = await adminApi.resetPassword(passwordUser.id, newPassword);
		if (result.code !== 0) {
			toast.error(describeResult(result));
		} else {
			showPasswordModal = false;
			passwordUser = null;
			passwordForm = { newPassword: '', confirmPassword: '' };
			toast.success(get(t)('admin.passwordResetSuccess'));
		}
		passwordSaving = false;
	}

	async function toggleUserStatus(user: ManagedUser) {
		if (actionLoadingUserId) return;

		const disabling = user.status === 'active';
		const actionText = disabling
			? get(t)('admin.toggleDisableAction')
			: get(t)('admin.toggleEnableAction');
		const values = { email: user.email };
		if (
			!(await confirmAction({
				tone: disabling ? 'destructive' : 'neutral',
				title: disabling
					? get(t)('admin.toggleDisableTitle', { values })
					: get(t)('admin.toggleEnableTitle', { values }),
				body: disabling ? get(t)('admin.toggleDisableBody') : get(t)('admin.toggleEnableBody'),
				confirmLabel: disabling
					? get(t)('admin.toggleDisableAction')
					: get(t)('admin.toggleEnableAction')
			}))
		) {
			return;
		}

		actionLoadingUserId = user.id;
		const result = await adminApi.toggleUserStatus(user.id);
		if (result.code !== 0) {
			toast.error(describeResult(result));
		} else {
			await loadUsers();
			toast.success(get(t)('admin.toggleStatusSuccess', { values: { action: actionText } }));
		}
		actionLoadingUserId = null;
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

	function openCreateModal() {
		createErrors.clear();
		showCreateModal = true;
		createForm = { email: '', password: '', name: '' };
		entityType = 'human';
		agentType = 'runner';
	}

	const hasActiveFilters = $derived(
		keyword.trim().length > 0 ||
			entityFilter !== 'all' ||
			roleFilter !== 'all' ||
			statusFilter !== 'all'
	);

	function resetFilters() {
		keyword = '';
		entityFilter = 'all';
		roleFilter = 'all';
		statusFilter = 'all';
	}

	function isBot(user: ManagedUser): boolean {
		return user.entity_type === 'bot';
	}

	function isSyntheticBotEmail(user: ManagedUser): boolean {
		return isBot(user) || user.email.toLowerCase().endsWith('@bot.sylvode.local');
	}

	function displayEmail(user: ManagedUser): string {
		return isSyntheticBotEmail(user) ? get(t)('uxGuardrails.admin.botAccount') : user.email;
	}

	function getAgentTypeLabel(agentTypeValue: string | null | undefined): string {
		const key = agentTypeKey(agentTypeValue);
		return get(t)(key ?? 'admin.botBadge');
	}

	function roleLabel(role: ManagedUser['role']): string {
		return role === 'admin' ? get(t)('roles.admin') : get(t)('roles.user');
	}

	function statusLabel(status: ManagedUser['status']): string {
		return status === 'active' ? get(t)('admin.active') : get(t)('admin.disabled');
	}
</script>

<div class="mx-auto max-w-7xl space-y-6">
	<PageHeader
		flush
		title={$t('admin.users')}
		description={$t('admin.usersSubtitle')}
		context={{
			segments: [{ id: 'admin', label: $t('admin.dashboard'), href: resolve('/(app)/admin') }],
			current: $t('admin.users')
		}}
		primary={{
			id: 'primary',
			label: $t('admin.createUser'),
			kind: 'primary',
			run: openCreateModal
		}}
	/>

	<div class="space-y-3 rounded-card border border-line bg-raised p-4">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<Segmented
				options={entityFilterOptions}
				value={entityFilter}
				onchange={(next) => (entityFilter = next)}
				label={$t('uxGuardrails.admin.entityFilterLabel')}
			/>
		</div>
		<div class="grid grid-cols-1 gap-3 lg:grid-cols-4">
			<div class="lg:col-span-2">
				<Input
					type="search"
					label={$t('common.search')}
					placeholder={$t('admin.userSearchPlaceholder')}
					bind:value={keyword}
				/>
			</div>
			<div>
				<label class="mb-1 block text-support font-medium text-fg" for="roleFilter"
					>{$t('admin.role')}</label
				>
				<select
					id="roleFilter"
					bind:value={roleFilter}
					class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				>
					<option value="all">{$t('issue.all')}</option>
					<option value="admin">{$t('roles.admin')}</option>
					<option value="user">{$t('roles.user')}</option>
				</select>
			</div>
			<div>
				<label class="mb-1 block text-support font-medium text-fg" for="statusFilter"
					>{$t('admin.status')}</label
				>
				<select
					id="statusFilter"
					bind:value={statusFilter}
					class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				>
					<option value="all">{$t('issue.all')}</option>
					<option value="active">{$t('admin.active')}</option>
					<option value="disabled">{$t('admin.disabled')}</option>
				</select>
			</div>
		</div>
	</div>

	{#if loading}
		<div
			class="space-y-3 rounded-card border border-line bg-raised p-4"
			role="status"
			aria-label={$t('common.loading')}
		>
			{#each Array(5)}
				<Skeleton height="44px" />
			{/each}
		</div>
	{:else if loadError}
		<div class="rounded-card border border-line bg-raised">
			<StateBlock
				kind="loadFailed"
				thing={$t('uxGuardrails.admin.usersThing')}
				message={loadError}
				action={{ run: () => void loadUsers() }}
				data-testid="admin-users-load-failed"
			/>
		</div>
	{:else if filteredUsers.length === 0}
		<div class="space-y-3 rounded-card border border-line bg-raised p-10 text-center text-fg-muted">
			<p>{$t('admin.noMatchedUsers')}</p>
			{#if hasActiveFilters}
				<div>
					<Button variant="secondary" size="sm" onclick={resetFilters}>
						{$t('uxGuardrails.admin.resetFilters')}
					</Button>
				</div>
			{/if}
		</div>
	{:else}
		<div class="overflow-hidden rounded-card border border-line bg-raised">
			<div class="space-y-3 p-3 md:hidden">
				{#each filteredUsers as user (user.id)}
					<div
						class="rounded-card border border-line p-4 {isBot(user) ? 'bg-surface' : 'bg-raised'}"
					>
						<div class="flex items-start justify-between gap-3">
							<div class="min-w-0">
								<p class="text-support font-semibold text-fg flex items-center gap-1.5">
									{#if isBot(user)}
										<BotIcon class="h-4 w-4 text-fg-muted" title={$t('admin.botBadge')} />
									{/if}
									<span>{user.name}</span>
								</p>
								<p class="mt-1 break-all text-support text-fg-muted">
									{displayEmail(user)}
								</p>
								<p class="mt-1 text-meta text-fg-muted">
									{$t('common.createdAt')}
									{formatDate(user.created_at)}
								</p>
							</div>
							<span
								class="inline-flex shrink-0 whitespace-nowrap rounded-full px-2.5 py-1 text-meta font-medium {user.status ===
								'active'
									? 'bg-success-soft text-success'
									: 'bg-danger-soft text-danger'}"
							>
								{statusLabel(user.status)}
							</span>
						</div>
						<div class="mt-3 flex flex-wrap items-center gap-2 text-meta text-fg-muted">
							<span>
								{$t('uxGuardrails.admin.roleLabel', { values: { role: roleLabel(user.role) } })}
							</span>
							{#if isBot(user)}
								<span
									class="inline-flex whitespace-nowrap rounded-full border border-line bg-raised px-2 py-0.5 text-meta font-medium text-fg"
								>
									{getAgentTypeLabel(user.agent_type)}
								</span>
							{/if}
						</div>
						<div class="mt-3 flex flex-wrap gap-2">
							<Button variant="text" size="sm" onclick={() => openEditUser(user)}
								>{$t('common.edit')}</Button
							>
							{#if !isBot(user)}
								<Button variant="secondary" size="sm" onclick={() => openResetPassword(user)}
									>{$t('admin.changePassword')}</Button
								>
							{/if}
							<Button
								variant={user.status === 'active' ? 'danger-quiet' : 'secondary'}
								size="sm"
								loading={actionLoadingUserId === user.id}
								onclick={() => toggleUserStatus(user)}
							>
								{user.status === 'active'
									? $t('admin.toggleDisableAction')
									: $t('admin.toggleEnableAction')}
							</Button>
						</div>
					</div>
				{/each}
			</div>
			<div class="hidden overflow-x-auto md:block">
				<table class="min-w-full divide-y divide-line">
					<thead class="bg-nav">
						<tr>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('admin.name')}</th
							>
							<th class="px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('admin.email')}</th
							>
							<th class="whitespace-nowrap px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('admin.role')}</th
							>
							<th class="whitespace-nowrap px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('common.createdAt')}</th
							>
							<th class="whitespace-nowrap px-4 py-3 text-left text-meta font-medium text-fg-muted"
								>{$t('admin.status')}</th
							>
							<th class="whitespace-nowrap px-4 py-3 text-right text-meta font-medium text-fg-muted"
								>{$t('common.actions')}</th
							>
						</tr>
					</thead>
					<tbody class="divide-y divide-line bg-raised">
						{#each filteredUsers as user (user.id)}
							<tr class={isBot(user) ? 'bg-surface' : ''}>
								<td class="px-4 py-3 text-support text-fg">
									<div class="flex items-center gap-1.5">
										{#if isBot(user)}
											<BotIcon
												class="h-4 w-4 shrink-0 text-fg-muted"
												title={$t('admin.botBadge')}
											/>
										{/if}
										<span>{user.name}</span>
									</div>
								</td>
								<td class="px-4 py-3 text-support text-fg-muted">{displayEmail(user)}</td>
								<td class="whitespace-nowrap px-4 py-3 text-support text-fg-muted">
									<div class="flex items-center gap-2 whitespace-nowrap">
										<span
											class="inline-flex whitespace-nowrap rounded-full px-2.5 py-0.5 text-meta font-medium text-fg {isBot(
												user
											)
												? 'border border-line bg-raised'
												: 'bg-surface'}"
										>
											{roleLabel(user.role)}
										</span>
										{#if isBot(user)}
											<span
												class="inline-flex whitespace-nowrap rounded-full border border-line bg-raised px-2 py-0.5 text-meta font-medium text-fg"
											>
												{getAgentTypeLabel(user.agent_type)}
											</span>
										{/if}
									</div>
								</td>
								<td class="whitespace-nowrap px-4 py-3 text-support text-fg-muted"
									>{formatDate(user.created_at)}</td
								>
								<td class="whitespace-nowrap px-4 py-3 text-support">
									<span
										class="inline-flex whitespace-nowrap rounded-full px-2.5 py-1 text-meta font-medium {user.status ===
										'active'
											? 'bg-success-soft text-success'
											: 'bg-danger-soft text-danger'}"
									>
										{statusLabel(user.status)}
									</span>
								</td>
								<td class="whitespace-nowrap px-4 py-3 text-right">
									<div class="flex justify-end gap-2 whitespace-nowrap">
										<Button variant="text" size="sm" onclick={() => openEditUser(user)}
											>{$t('common.edit')}</Button
										>
										{#if !isBot(user)}
											<Button variant="secondary" size="sm" onclick={() => openResetPassword(user)}>
												{$t('admin.changePassword')}
											</Button>
										{/if}
										<Button
											variant={user.status === 'active' ? 'danger-quiet' : 'secondary'}
											size="sm"
											loading={actionLoadingUserId === user.id}
											onclick={() => toggleUserStatus(user)}
										>
											{user.status === 'active'
												? $t('admin.toggleDisableAction')
												: $t('admin.toggleEnableAction')}
										</Button>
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

<Modal bind:open={showCreateModal} title={$t('admin.createNewUser')}>
	<form
		novalidate
		onsubmit={(event) => {
			event.preventDefault();
			handleCreateUser();
		}}
		class="space-y-4"
	>
		<div>
			<label class="mb-1 block text-support font-medium text-fg" for="entityType"
				>{$t('admin.entityType')}</label
			>
			<select
				id="entityType"
				bind:value={entityType}
				class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
			>
				<option value="human">{$t('admin.human')}</option>
				<option value="bot">{$t('admin.bot')}</option>
			</select>
		</div>
		<Input
			type="email"
			label={$t('admin.email')}
			placeholder={$t('uxGuardrails.admin.emailPlaceholder')}
			bind:value={createForm.email}
			error={createErrors.get('email')}
			oninput={() => createErrors.clear('email')}
			required
		/>
		{#if entityType === 'human'}
			<Input
				type="password"
				label={$t('auth.password')}
				placeholder={$t('uxGuardrails.admin.passwordPlaceholder')}
				bind:value={createForm.password}
				error={createErrors.get('password')}
				oninput={() => createErrors.clear('password')}
				required
				minlength={8}
			/>
		{/if}
		<Input
			label={$t('admin.name')}
			placeholder={$t('uxGuardrails.admin.namePlaceholder')}
			bind:value={createForm.name}
			error={createErrors.get('name')}
			oninput={() => createErrors.clear('name')}
			required
		/>
		{#if entityType === 'bot'}
			<div>
				<label class="mb-1 block text-support font-medium text-fg" for="agentType"
					>{$t('admin.agentType')}</label
				>
				<select
					id="agentType"
					bind:value={agentType}
					class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				>
					{#each AGENT_TYPES as type (type)}
						<option value={type}>{$t(`agentTypes.${type}`)}</option>
					{/each}
				</select>
				<p class="mt-1 text-meta text-fg-muted">{$t('admin.agentTypeHelp')}</p>
			</div>
		{/if}
		<div class="flex justify-end gap-2 pt-2">
			<Button variant="secondary" onclick={() => (showCreateModal = false)}
				>{$t('common.cancel')}</Button
			>
			<Button variant="primary" type="submit" loading={creating}>{$t('common.create')}</Button>
		</div>
	</form>
</Modal>

<Modal bind:open={showEditModal} title={$t('admin.editUser')}>
	{#if editingUserId}
		<form
			novalidate
			onsubmit={(event) => {
				event.preventDefault();
				saveUserProfile();
			}}
			class="space-y-4"
		>
			<Input
				label={$t('admin.name')}
				placeholder={$t('uxGuardrails.admin.namePlaceholder')}
				bind:value={editForm.name}
				error={editErrors.get('name')}
				oninput={() => editErrors.clear('name')}
				required
			/>
			<Input
				type="email"
				label={$t('admin.email')}
				placeholder={$t('uxGuardrails.admin.emailPlaceholder')}
				bind:value={editForm.email}
				error={editErrors.get('email')}
				oninput={() => editErrors.clear('email')}
				required
			/>
			<div>
				<label class="mb-1 block text-support font-medium text-fg" for="editRole"
					>{$t('admin.role')}</label
				>
				<select
					id="editRole"
					bind:value={editForm.role}
					class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				>
					<option value="user">{$t('roles.user')}</option>
					<option value="admin">{$t('roles.admin')}</option>
				</select>
			</div>
			<div class="flex justify-end gap-2 pt-2">
				<Button variant="secondary" onclick={() => (showEditModal = false)}
					>{$t('common.cancel')}</Button
				>
				<Button variant="primary" type="submit" loading={editSaving}>{$t('common.save')}</Button>
			</div>
		</form>
	{/if}
</Modal>

<Modal bind:open={showPasswordModal} title={$t('admin.changePassword')}>
	{#if passwordUser}
		<form
			novalidate
			onsubmit={(event) => {
				event.preventDefault();
				savePassword();
			}}
			class="space-y-4"
		>
			<div class="text-support text-fg-muted">
				{$t('uxGuardrails.admin.userTargetLabel', { values: { email: passwordUser.email } })}
			</div>
			<Input
				type="password"
				label={$t('settings.newPassword')}
				placeholder={$t('uxGuardrails.admin.passwordPlaceholder')}
				bind:value={passwordForm.newPassword}
				error={passwordErrors.get('newPassword')}
				oninput={() => passwordErrors.clear('newPassword')}
				required
				minlength={8}
			/>
			<Input
				type="password"
				label={$t('settings.confirmPassword')}
				placeholder={$t('uxGuardrails.admin.passwordPlaceholder')}
				bind:value={passwordForm.confirmPassword}
				error={passwordErrors.get('confirmPassword')}
				oninput={() => passwordErrors.clear('confirmPassword')}
				required
				minlength={8}
			/>
			<div class="flex justify-end gap-2 pt-2">
				<Button variant="secondary" onclick={() => (showPasswordModal = false)}
					>{$t('common.cancel')}</Button
				>
				<Button variant="primary" type="submit" loading={passwordSaving}>{$t('common.save')}</Button
				>
			</div>
		</form>
	{/if}
</Modal>
