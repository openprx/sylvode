<svelte:options runes />

<script lang="ts">
	import { describeResult } from '#lib/i18n/describe.js';
	import { setLocale } from '#lib/i18n/index.js';
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import Eye from '@lucide/svelte/icons/eye';
	import EyeOff from '@lucide/svelte/icons/eye-off';
	import { authApi } from '#lib/api/auth.js';
	import { toast } from '#lib/stores/toast.js';
	import { setupBody, validateSetup } from '#lib/setup/rules.js';
	import BrandMark from '#lib/shell/brand/BrandMark.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Input from '#lib/components/Input.svelte';

	let checking = $state(true);
	let statusError = $state('');
	let saving = $state(false);
	let formError = $state('');
	let showPassword = $state(false);
	let showConfirm = $state(false);
	let form = $state({ name: '', email: '', password: '', confirm: '' });

	const currentLocale = $derived($locale === 'en' ? 'en' : 'zh');

	onMount(async () => {
		const response = await authApi.setupStatus();
		if (response.code !== 0) {
			statusError = describeResult(response);
		} else if (!response.data?.needs_setup) {
			goto(resolve('/(auth)/auth/login'));
			return;
		}
		checking = false;
	});

	async function submit(event: SubmitEvent) {
		event.preventDefault();
		if (saving) return;
		const problem = validateSetup(form);
		formError = problem ? get(t)(problem) : '';
		if (problem) {
			toast.error(formError);
			return;
		}

		saving = true;
		const response = await authApi.register(setupBody(form));
		saving = false;
		if (response.code !== 0) {
			formError = describeResult(response);
			toast.error(formError);
			return;
		}
		toast.success(get(t)('setup.created'));
		goto(resolve('/(auth)/auth/login'));
	}
</script>

<svelte:head>
	<title>{$t('setup.pageTitle')}</title>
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
			<h1 class="text-page font-semibold text-fg">{$t('setup.title')}</h1>
			<p class="mt-2 text-support text-fg-muted">{$t('setup.subtitle')}</p>
		</div>

		{#if checking && !statusError}
			<p class="text-center text-support text-fg-muted" role="status">{$t('setup.checking')}</p>
		{:else if statusError}
			<div class="rounded-card border border-line bg-raised p-8 space-y-4 text-center">
				<p class="text-support text-danger" role="alert">{statusError}</p>
				<a
					class="inline-flex min-h-11 items-center text-support text-fg underline"
					href={resolve('/(auth)/auth/login')}>{$t('setup.backToLogin')}</a
				>
			</div>
		{:else}
			<form
				class="rounded-card border border-line bg-raised p-8 space-y-4"
				novalidate
				onsubmit={submit}
			>
				{#if formError}
					<div
						class="rounded-control border border-danger bg-danger-soft px-3 py-2 text-support text-danger"
						role="alert"
					>
						{formError}
					</div>
				{/if}

				<Input
					label={$t('setup.name')}
					placeholder={$t('uxGuardrails.admin.namePlaceholder')}
					bind:value={form.name}
					oninput={() => (formError = '')}
					required
				/>
				<Input
					type="email"
					label={$t('setup.email')}
					placeholder={$t('placeholders.emailPlaceholder')}
					bind:value={form.email}
					oninput={() => (formError = '')}
					required
				/>

				<div>
					<label for="setup-password" class="block text-support font-medium text-fg">
						{$t('setup.password')}
						<span class="text-danger" aria-hidden="true">*</span>
					</label>
					<div class="relative mt-1 flex items-center">
						<input
							id="setup-password"
							type={showPassword ? 'text' : 'password'}
							placeholder={$t('uxGuardrails.admin.passwordPlaceholder')}
							bind:value={form.password}
							oninput={() => (formError = '')}
							required
							minlength={8}
							class="block w-full rounded-control border border-input bg-field py-2 pl-3 pr-10 text-fg"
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
					<p class="mt-1 text-meta text-fg-muted">{$t('setup.passwordHint')}</p>
				</div>

				<div>
					<label for="setup-confirm" class="block text-support font-medium text-fg">
						{$t('setup.confirm')}
						<span class="text-danger" aria-hidden="true">*</span>
					</label>
					<div class="relative mt-1 flex items-center">
						<input
							id="setup-confirm"
							type={showConfirm ? 'text' : 'password'}
							placeholder={$t('placeholders.passwordPlaceholder')}
							bind:value={form.confirm}
							oninput={() => (formError = '')}
							required
							minlength={8}
							class="block w-full rounded-control border border-input bg-field py-2 pl-3 pr-10 text-fg"
						/>
						<button
							type="button"
							class="absolute right-2 inline-flex h-7 w-7 items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg"
							aria-label={showConfirm
								? $t('uxGuardrails.auth.hidePassword')
								: $t('uxGuardrails.auth.showPassword')}
							onclick={() => (showConfirm = !showConfirm)}
						>
							{#if showConfirm}
								<EyeOff size={16} aria-hidden="true" />
							{:else}
								<Eye size={16} aria-hidden="true" />
							{/if}
						</button>
					</div>
				</div>

				<div class="flex justify-end">
					<Button
						variant="primary"
						type="submit"
						loading={saving}
						loadingLabel={$t('setup.submitting')}
					>
						{$t('setup.submit')}
					</Button>
				</div>
			</form>
		{/if}
	</div>
</div>
