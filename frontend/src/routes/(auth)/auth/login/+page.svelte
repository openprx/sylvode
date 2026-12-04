<svelte:options runes />

<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { setLocale } from '#lib/i18n/index.js';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import { apiClient } from '#lib/api/client.js';
	import { authApi } from '#lib/api/auth.js';
	import { authStore } from '#lib/stores/auth.js';
	import { toast } from '#lib/stores/toast.js';
	import { safeReturnTo } from '#lib/oauth/return-to.js';
	import { onMount } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import Eye from '@lucide/svelte/icons/eye';
	import EyeOff from '@lucide/svelte/icons/eye-off';
	import BrandMark from '#lib/shell/brand/BrandMark.svelte';

	let email = $state('');
	let password = $state('');
	let showPassword = $state(false);
	let loading = $state(false);
	let formError = $state('');
	let needsSetup = $state(false);

	const currentLocale = $derived($locale === 'en' ? 'en' : 'zh');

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
</script>

<svelte:head>
	<title>{$t('pageTitle.login')}</title>
</svelte:head>

<div class="relative min-h-screen flex items-center justify-center bg-canvas px-4">
	<div
		class="fixed right-4 top-4 inline-flex items-center rounded-full border border-line bg-raised p-0.5 text-meta"
		role="group"
		aria-label={$t('uxGuardrails.auth.switchLanguage')}
	>
		<button
			type="button"
			class="rounded-full px-3 py-1 font-medium motion-safe:transition-colors {currentLocale ===
			'zh'
				? 'border border-fg bg-selected text-fg'
				: 'border border-transparent text-fg-muted hover:text-fg'}"
			aria-pressed={currentLocale === 'zh'}
			onclick={() => setLocale('zh')}
		>
			中文
		</button>
		<button
			type="button"
			class="rounded-full px-3 py-1 font-medium motion-safe:transition-colors {currentLocale ===
			'en'
				? 'border border-fg bg-selected text-fg'
				: 'border border-transparent text-fg-muted hover:text-fg'}"
			aria-pressed={currentLocale === 'en'}
			onclick={() => setLocale('en')}
		>
			English
		</button>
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
							class="block w-full rounded-control border border-input bg-field py-2 pl-3 pr-10 text-fg"
							placeholder={$t('placeholders.passwordPlaceholder')}
						/>
						<button
							type="button"
							class="absolute right-2 inline-flex h-7 w-7 items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg"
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
