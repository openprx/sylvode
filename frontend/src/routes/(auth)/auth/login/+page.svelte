<svelte:options runes />

<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import LocaleSwitcher from '#lib/components/LocaleSwitcher.svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import { apiClient } from '#lib/api/client.js';
	import { authApi } from '#lib/api/auth.js';
	import {
		discoverWorkspaceSso,
		startSsoLogin,
		type PublicSsoProvider
	} from '#lib/api/enterprise.js';
	import { validateHttpsSsoUrl } from '#lib/enterprise/global.js';
	import { authStore } from '#lib/stores/auth.js';
	import { toast } from '#lib/stores/toast.js';
	import { safeReturnTo } from '#lib/oauth/return-to.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import ChevronUp from '@lucide/svelte/icons/chevron-up';
	import Eye from '@lucide/svelte/icons/eye';
	import EyeOff from '@lucide/svelte/icons/eye-off';
	import KeyRound from '@lucide/svelte/icons/key-round';
	import BrandMark from '#lib/shell/brand/BrandMark.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';

	let email = $state('');
	let password = $state('');
	let showPassword = $state(false);
	let loading = $state(false);
	let formError = $state('');
	let needsSetup = $state(false);

	// Enterprise SSO discovery & launch state
	let ssoOpen = $state(false);
	let ssoWorkspaceSlug = $state('');
	let ssoLoading = $state(false);
	let ssoError = $state('');
	let ssoDiscovered = $state(false);
	let ssoProviders = $state<PublicSsoProvider[]>([]);
	let ssoLaunchingId = $state<string | null>(null);

	// The link to the first-run page shows only while the instance has no account; a failed check
	// shows nothing.
	onMount(async () => {
		const status = await authApi.setupStatus();
		needsSetup = status.code === 0 && status.data?.needs_setup === true;
	});

	async function handleLogin(event: SubmitEvent) {
		event.preventDefault();
		if (loading) return;
		formError = '';

		if (!email.trim() || !password) {
			const msg = get(t)('auth.required');
			formError = msg;
			toast.error(msg);
			return;
		}

		loading = true;
		const response = await authApi.login({ email: email.trim(), password });
		if (!apiClient.isAuthResultCurrent(response)) {
			loading = false;
			return;
		}

		if (response.code !== 0) {
			const msg = describeResult(response);
			formError = msg;
			toast.error(msg);
		} else if (response.data) {
			authStore.setUser(response.data.user);
			toast.success(get(t)('auth.loginSuccess'));
			// Only the consent page's own address is accepted as a return target (contract 14.4).
			const returnTo = safeReturnTo(page.url.searchParams.get('return_to'));
			if (returnTo) {
				// eslint-disable-next-line svelte/no-navigation-without-resolve -- validated same-origin path
				goto(returnTo);
			} else {
				goto(resolve('/(app)/workspace'));
			}
		}

		loading = false;
	}

	async function handleDiscoverSso(event: SubmitEvent) {
		event.preventDefault();
		if (ssoLoading) return;
		ssoError = '';
		const slug = ssoWorkspaceSlug.trim();
		if (!slug) {
			ssoError = get(t)('enterprise.loginSso.slugRequired');
			return;
		}
		ssoLoading = true;
		const res = await discoverWorkspaceSso(slug);
		ssoLoading = false;
		if (res.code !== 0 || !res.data) {
			ssoProviders = [];
			ssoDiscovered = false;
			ssoError = describeResult(res);
			return;
		}
		ssoProviders = res.data.items ?? [];
		ssoDiscovered = true;
	}

	async function handleLaunchSso(provider: PublicSsoProvider) {
		if (ssoLaunchingId) return;
		ssoError = '';
		ssoLaunchingId = provider.id;
		const returnTo = safeReturnTo(page.url.searchParams.get('return_to')) ?? undefined;
		const redirectUri =
			typeof window !== 'undefined' ? `${window.location.origin}/auth/sso/callback` : undefined;
		const res = await startSsoLogin(provider.id, {
			...(returnTo ? { redirect_to: returnTo } : {}),
			...(redirectUri ? { redirect_uri: redirectUri } : {})
		});
		if (res.code !== 0 || !res.data) {
			ssoLaunchingId = null;
			ssoError = describeResult(res);
			return;
		}
		const check = validateHttpsSsoUrl(res.data.authorization_url);
		if (!check.ok) {
			ssoLaunchingId = null;
			ssoError = get(t)('enterprise.loginSso.invalidRedirect');
			return;
		}
		if (typeof sessionStorage !== 'undefined') {
			// Never store PKCE verifier or OIDC nonce client-side; both remain strictly server-side.
			sessionStorage.setItem(
				'sv_sso_pending',
				JSON.stringify({
					provider_id: provider.id,
					state: res.data.state
				})
			);
		}
		window.location.assign(check.url);
	}
</script>

<svelte:head>
	<title>{$t('pageTitle.login')}</title>
</svelte:head>

<div class="relative min-h-screen flex items-center justify-center bg-canvas px-4">
	<div class="fixed end-4 top-4 z-40">
		<LocaleSwitcher variant="compact" />
	</div>

	<div class="max-w-md w-full space-y-8">
		<div class="text-center">
			<div class="mb-4 flex justify-center">
				<BrandMark decorative size={40} />
			</div>
			<h1 class="text-page font-semibold text-fg">Sylvode</h1>
			<p class="mt-2 text-support text-fg-muted">{$t('auth.subtitle')}</p>
		</div>

		<form
			class="mt-8 space-y-6 rounded-card border border-line bg-raised p-8"
			novalidate
			onsubmit={handleLogin}
		>
			{#if formError}
				<div
					class="rounded-control border border-danger bg-danger-soft px-3 py-2 text-support text-danger"
					role="alert"
				>
					{formError}
				</div>
			{/if}

			<div class="space-y-4">
				<div>
					<label for="email" class="block text-support font-medium text-fg"
						>{$t('auth.email')}</label
					>
					<input
						id="email"
						type="email"
						bind:value={email}
						oninput={() => (formError = '')}
						required
						class="mt-1 block w-full rounded-control border border-input bg-field px-3 py-2 text-fg"
						placeholder={$t('placeholders.emailPlaceholder')}
					/>
				</div>

				<div>
					<label for="password" class="block text-support font-medium text-fg"
						>{$t('auth.password')}</label
					>
					<div class="relative mt-1 flex items-center">
						<input
							id="password"
							type={showPassword ? 'text' : 'password'}
							bind:value={password}
							oninput={() => (formError = '')}
							required
							class="block w-full rounded-control border border-input bg-field py-2 ps-3 pe-10 text-fg"
							placeholder={$t('placeholders.passwordPlaceholder')}
						/>
						<button
							type="button"
							class="absolute end-2 inline-flex h-7 w-7 items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg"
							aria-label={showPassword
								? $t('uxGuardrails.auth.hidePassword')
								: $t('uxGuardrails.auth.showPassword')}
							onclick={() => (showPassword = !showPassword)}
						>
							{#if showPassword}
								<EyeOff size={16} aria-hidden="true" />
							{:else}
								<Eye size={16} aria-hidden="true" />
							{/if}
						</button>
					</div>
				</div>
			</div>

			<button
				type="submit"
				disabled={loading}
				class="w-full flex justify-center py-2 px-4 border border-transparent rounded-control text-label font-medium text-on-primary rf-filled bg-primary disabled:bg-surface disabled:text-fg-muted disabled:cursor-not-allowed"
			>
				{loading ? $t('auth.loginLoading') : $t('auth.login')}
			</button>
		</form>

		<div class="rounded-card border border-line bg-raised" data-testid="login-enterprise-sso">
			<button
				type="button"
				class="flex w-full items-center justify-between gap-2 px-6 py-4 text-start text-label font-medium text-fg"
				aria-expanded={ssoOpen}
				onclick={() => (ssoOpen = !ssoOpen)}
				data-testid="login-sso-toggle"
			>
				<span class="inline-flex items-center gap-2">
					<KeyRound size={16} aria-hidden="true" />
					<span>{$t('enterprise.loginSso.toggle')}</span>
				</span>
				{#if ssoOpen}
					<ChevronUp size={16} aria-hidden="true" />
				{:else}
					<ChevronDown size={16} aria-hidden="true" />
				{/if}
			</button>

			{#if ssoOpen}
				<div class="space-y-4 border-t border-line px-6 py-5">
					<p class="text-support text-fg-muted">{$t('enterprise.loginSso.description')}</p>

					{#if ssoError}
						<div
							class="rounded-control border border-danger bg-danger-soft px-3 py-2 text-support text-danger"
							role="alert"
						>
							{ssoError}
						</div>
					{/if}

					<form class="space-y-3" onsubmit={handleDiscoverSso} novalidate>
						<div>
							<label for="sso-workspace-slug" class="block text-support font-medium text-fg">
								{$t('enterprise.loginSso.slugLabel')}
							</label>
							<input
								id="sso-workspace-slug"
								type="text"
								bind:value={ssoWorkspaceSlug}
								oninput={() => {
									ssoError = '';
									ssoDiscovered = false;
								}}
								class="mt-1 block w-full rounded-control border border-input bg-field px-3 py-2 text-fg"
								placeholder={$t('enterprise.loginSso.slugPlaceholder')}
								autocomplete="organization"
							/>
						</div>
						<button
							type="submit"
							disabled={ssoLoading}
							class="w-full flex justify-center py-2 px-4 border border-line rounded-control text-label font-medium bg-surface text-fg disabled:cursor-not-allowed"
							data-testid="login-sso-discover-btn"
						>
							{ssoLoading
								? $t('enterprise.loginSso.discovering')
								: $t('enterprise.loginSso.discoverAction')}
						</button>
					</form>

					{#if ssoDiscovered && ssoProviders.length === 0}
						<p class="text-support text-fg-muted">{$t('enterprise.loginSso.noProviders')}</p>
					{:else if ssoProviders.length > 0}
						<div class="space-y-2" data-testid="login-sso-provider-list">
							{#each ssoProviders as provider (provider.id)}
								<button
									type="button"
									disabled={ssoLaunchingId !== null}
									onclick={() => void handleLaunchSso(provider)}
									class="flex w-full items-center justify-between gap-2 rounded-control border border-line bg-field px-4 py-2.5 text-label font-medium text-fg hover:bg-surface disabled:cursor-not-allowed"
									data-testid={`login-sso-launch-${provider.slug}`}
								>
									<span>
										{ssoLaunchingId === provider.id
											? $t('enterprise.loginSso.launching', {
													values: { name: provider.display_name }
												})
											: $t('enterprise.loginSso.launchAction', {
													values: { name: provider.display_name }
												})}
									</span>
									<StatusChip tone="neutral">{provider.protocol.toUpperCase()}</StatusChip>
								</button>
							{/each}
						</div>
					{/if}
				</div>
			{/if}
		</div>

		{#if needsSetup}
			<p class="text-center">
				<a
					class="inline-flex min-h-11 items-center text-support text-fg underline"
					href={resolve('/(auth)/auth/setup')}>{$t('setup.loginLink')}</a
				>
			</p>
		{/if}
	</div>
</div>
