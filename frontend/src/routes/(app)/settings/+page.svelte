<script lang="ts">
	import PageHeader from '#lib/ui/page-header/PageHeader.svelte';
	import { describeResult } from '#lib/i18n/describe.js';
	import { setLocale } from '#lib/i18n/index.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { authApi, type User } from '#lib/api/auth.js';
	import { authStore } from '#lib/stores/auth.js';
	import { toast } from '#lib/stores/toast.js';
	import { setTheme, theme, type Theme } from '#lib/theme.js';
	import Card from '#lib/components/Card.svelte';
	import Input from '#lib/components/Input.svelte';
	import Avatar from '#lib/ui/avatar/Avatar.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import ConnectedAppsPersonal from '#lib/oauth/ConnectedAppsPersonal.svelte';
	import NotificationPreferences from '#lib/notifications/NotificationPreferences.svelte';
	import { locale, t } from 'svelte-i18n';

	let loading = $state(true);
	let loadError = $state('');
	let savingProfile = $state(false);
	let savingPassword = $state(false);
	let currentTheme = $state<Theme>('light');
	let avatarImgFailed = $state(false);

	let profileForm = $state({
		name: '',
		email: '',
		avatarUrl: ''
	});
	let passwordForm = $state({
		currentPassword: '',
		newPassword: '',
		confirmPassword: ''
	});

	const validAvatarPreviewUrl = $derived.by(() => {
		const raw = profileForm.avatarUrl.trim();
		if (!raw || avatarImgFailed) return null;
		try {
			const parsed = new URL(raw);
			return parsed.protocol === 'https:' || parsed.protocol === 'http:' ? parsed.href : null;
		} catch {
			return null;
		}
	});

	$effect(() => {
		void profileForm.avatarUrl;
		avatarImgFailed = false;
	});

	async function loadProfile() {
		loading = true;
		loadError = '';
		const response = await authApi.me();
		if (response.code !== 0) {
			loadError = describeResult(response);
			loading = false;
			return;
		}

		if (response.data) {
			const user = response.data.user as User;
			profileForm = {
				name: user.name || '',
				email: user.email || '',
				avatarUrl: user.avatar_url || ''
			};
			authStore.setUser(user);
		}

		loading = false;
	}

	onMount(() => {
		currentTheme = get(theme);
		void loadProfile();
	});

	async function saveProfile() {
		savingProfile = true;
		const response = await authApi.updateProfile({
			name: profileForm.name,
			email: profileForm.email,
			avatar_url: profileForm.avatarUrl || null
		});

		if (response.code === 0 && response.data?.user) {
			const user = response.data.user;
			profileForm = {
				name: user.name || '',
				email: user.email || '',
				avatarUrl: user.avatar_url || ''
			};
			authStore.setUser(user);
			toast.success($t('settings.profileSaved'));
		} else {
			toast.error(describeResult(response));
		}
		savingProfile = false;
	}

	async function updatePassword() {
		if (!passwordForm.currentPassword || !passwordForm.newPassword) {
			toast.error($t('settings.passwordIncomplete'));
			return;
		}
		if (passwordForm.newPassword.length < 8) {
			toast.error($t('settings.passwordLength'));
			return;
		}
		if (passwordForm.newPassword !== passwordForm.confirmPassword) {
			toast.error($t('settings.passwordMismatch'));
			return;
		}

		savingPassword = true;
		const response = await authApi.updatePassword({
			current_password: passwordForm.currentPassword,
			new_password: passwordForm.newPassword
		});

		if (response.code === 0) {
			passwordForm = { currentPassword: '', newPassword: '', confirmPassword: '' };
			toast.success($t('settings.passwordSaved'));
		} else {
			toast.error(describeResult(response));
		}
		savingPassword = false;
	}

	function handleThemeChange(event: Event) {
		const next = (event.target as HTMLSelectElement).value as Theme;
		currentTheme = next;
		setTheme(next);
	}
</script>

<div class="mx-auto max-w-7xl space-y-6">
	<PageHeader flush title={$t('settings.title')} description={$t('settings.subtitle')} />

	<!-- Appearance & Language (instant-apply, no Save button) -->
	<Card>
		<div class="flex flex-wrap items-center justify-between gap-2">
			<div>
				<h2 class="text-subhead font-semibold text-fg">
					{$t('uxP4.personalSettings.appearanceTitle')}
				</h2>
				<p class="mt-1 text-support text-fg-muted">
					{$t('uxP4.personalSettings.appearanceDescription')}
				</p>
			</div>
			<StatusChip tone="neutral">{$t('uxP4.personalSettings.instantApply')}</StatusChip>
		</div>
		<div class="mt-4 grid grid-cols-1 gap-4 md:grid-cols-2">
			<div>
				<label class="mb-1 block text-support font-medium text-fg" for="theme"
					>{$t('settings.theme')}</label
				>
				<select
					id="theme"
					class="block w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
					onchange={handleThemeChange}
					value={currentTheme}
				>
					<option value="light">{$t('settings.themeLight')}</option>
					<option value="dark">{$t('settings.themeDark')}</option>
					<option value="system">{$t('settings.themeSystem')}</option>
				</select>
			</div>
			<div>
				<label class="mb-1 block text-support font-medium text-fg" for="language"
					>{$t('settings.language')}</label
				>
				<select
					id="language"
					class="block w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
					onchange={(e) => setLocale((e.target as HTMLSelectElement).value)}
					value={$locale}
				>
					<option value="zh">{$t('settings.zh')}</option>
					<option value="en">{$t('settings.en')}</option>
				</select>
			</div>
		</div>
	</Card>

	{#if loading}
		<StateBlock kind="loading" thing={$t('uxP4.personalSettings.thing')} />
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			thing={$t('uxP4.personalSettings.thing')}
			message={loadError}
			action={{ run: () => void loadProfile() }}
		/>
	{:else}
		<!-- Profile (explicit Save + live avatar preview) -->
		<Card>
			<div class="flex flex-wrap items-center justify-between gap-4">
				<div>
					<h2 class="text-subhead font-semibold text-fg">
						{$t('settings.profile')}
					</h2>
					<p class="mt-1 text-support text-fg-muted">
						{$t('uxP4.personalSettings.profileDescription')}
					</p>
				</div>
				<div class="flex items-center gap-3" data-testid="profile-avatar-preview">
					{#if validAvatarPreviewUrl}
						<img
							src={validAvatarPreviewUrl}
							alt={$t('uxP4.personalSettings.avatarPreview')}
							class="h-12 w-12 rounded-full border border-line object-cover"
							onerror={() => (avatarImgFailed = true)}
						/>
					{:else}
						<Avatar name={profileForm.name || profileForm.email || '?'} size="lg" />
					{/if}
					<div class="text-meta text-fg-muted">
						<div class="font-medium text-fg">{profileForm.name || '-'}</div>
						<div>{profileForm.email || '-'}</div>
					</div>
				</div>
			</div>

			<form
				onsubmit={(e) => {
					e.preventDefault();
					void saveProfile();
				}}
			>
				<div class="mt-4 grid grid-cols-1 gap-4 md:grid-cols-2">
					<Input label={$t('admin.name')} bind:value={profileForm.name} />
					<Input label={$t('auth.email')} type="email" bind:value={profileForm.email} />
					<div class="md:col-span-2">
						<Input
							label={$t('settings.avatarUrl')}
							type="url"
							bind:value={profileForm.avatarUrl}
							placeholder="https://..."
						/>
					</div>
				</div>
				<div class="mt-4 flex justify-end">
					<Button variant="primary" type="submit" loading={savingProfile}
						>{$t('settings.saveProfile')}</Button
					>
				</div>
			</form>
		</Card>

		<Card>
			<h2 class="text-subhead font-semibold text-fg">
				{$t('settings.changePassword')}
			</h2>
			<form
				onsubmit={(e) => {
					e.preventDefault();
					void updatePassword();
				}}
			>
				<div class="mt-4 grid grid-cols-1 gap-4 md:grid-cols-3">
					<Input
						type="password"
						label={$t('settings.currentPassword')}
						bind:value={passwordForm.currentPassword}
					/>
					<Input
						type="password"
						label={$t('settings.newPassword')}
						bind:value={passwordForm.newPassword}
					/>
					<Input
						type="password"
						label={$t('settings.confirmPassword')}
						bind:value={passwordForm.confirmPassword}
					/>
				</div>
				<div class="mt-4 flex justify-end">
					<Button variant="secondary" type="submit" loading={savingPassword}
						>{$t('settings.updatePassword')}</Button
					>
				</div>
			</form>
		</Card>

		<NotificationPreferences />

		<ConnectedAppsPersonal />
	{/if}
</div>
