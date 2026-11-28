<svelte:options runes />

<script lang="ts">
	/**
	 * Reveals one secret in place: one POST per press, the clear value held only in this component's
	 * state, hidden again after 30 seconds, when the window loses focus or the page is hidden, when
	 * the record changes and when the component goes away. Nothing is written to a store, the URL
	 * or browser storage.
	 */
	import { onMount, untrack } from 'svelte';
	import { Check, Copy, Eye, EyeOff } from '@lucide/svelte';
	import { t } from 'svelte-i18n';
	import { type FieldTypeSecretSwitches, type FormField, formsApi } from '#lib/api/forms.js';
	import Button from '#lib/ui/button/Button.svelte';
	import {
		SECRET_REVEAL_SECONDS,
		loadSecretSwitches,
		pageIsSecureContext,
		retryAfterSeconds,
		revealBlock
	} from '#lib/forms/secret.js';

	interface Props {
		recordId: string;
		field: Pick<FormField, 'key' | 'label'>;
	}

	let { recordId, field }: Props = $props();

	let config = $state<FieldTypeSecretSwitches | null>(null);
	let value = $state<string | null>(null);
	let busy = $state(false);
	let secondsLeft = $state(0);
	let waitSeconds = $state(0);
	let errorCode = $state<string | null>(null);
	let copyState = $state<'idle' | 'copied' | 'failed'>('idle');
	let ticker: ReturnType<typeof setInterval> | null = null;
	// Bumped on every hide so an answer that arrives after it is dropped.
	let generation = 0;

	const label = $derived(field.label?.trim() || field.key.replaceAll('_', ' '));
	const block = $derived(config ? revealBlock(config, pageIsSecureContext()) : null);

	onMount(() => {
		void loadSecretSwitches().then((result) => (config = result));
		return hide;
	});

	// A different record or field never shows the previous value.
	$effect(() => {
		void recordId;
		void field.key;
		untrack(hide);
	});

	function stopTicker() {
		if (ticker !== null) clearInterval(ticker);
		ticker = null;
	}

	function startTicker() {
		if (ticker !== null) return;
		ticker = setInterval(() => {
			if (secondsLeft > 0) {
				secondsLeft -= 1;
				if (secondsLeft === 0) hide();
			}
			if (waitSeconds > 0) waitSeconds -= 1;
			if (secondsLeft === 0 && waitSeconds === 0) stopTicker();
		}, 1000);
	}

	function hide() {
		generation += 1;
		value = null;
		secondsLeft = 0;
		copyState = 'idle';
		if (waitSeconds === 0) stopTicker();
	}

	async function reveal() {
		if (busy || waitSeconds > 0 || block !== null) return;
		busy = true;
		errorCode = null;
		const mine = ++generation;
		const result = await formsApi.revealSecret(recordId, field.key);
		busy = false;
		if (mine !== generation) return;
		if (result.code === 0 && result.data) {
			value = result.data.value;
			secondsLeft = SECRET_REVEAL_SECONDS;
			startTicker();
			return;
		}
		if (result.code === 429) {
			waitSeconds = retryAfterSeconds(result.details);
			startTicker();
			return;
		}
		errorCode = result.error_code ?? 'fallback';
	}

	async function copy() {
		if (value === null) return;
		try {
			await navigator.clipboard.writeText(value);
			copyState = 'copied';
		} catch {
			copyState = 'failed';
		}
	}

	function errorText(code: string): string {
		const known = [
			'secret_reveal_denied',
			'secret_not_set',
			'secret_unavailable',
			'secret_requires_tls'
		];
		return $t(`lowcode.forms.secret.reveal.errors.${known.includes(code) ? code : 'fallback'}`);
	}
</script>

<!-- A page that is no longer in front, or a window that lost focus, must not keep a secret on screen. -->
<svelte:window onblur={hide} />
<svelte:document onvisibilitychange={() => document.hidden && hide()} />

<div class="space-y-1.5" data-secret-reveal={field.key}>
	{#if value !== null}
		<div class="flex flex-wrap items-center gap-2">
			<code
				class="min-w-0 max-w-full break-all rounded-control border border-line bg-surface px-2 py-1 font-mono text-meta text-fg"
				data-secret-revealed={field.key}
				aria-label={$t('lowcode.forms.secret.reveal.revealedLabel', { values: { field: label } })}
				>{value}</code
			>
			<Button size="sm" variant="secondary" onclick={copy}>
				{#if copyState === 'copied'}
					<Check class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
					{$t('lowcode.forms.secret.reveal.copied')}
				{:else}
					<Copy class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
					{$t('lowcode.forms.secret.reveal.copy')}
				{/if}
			</Button>
			<Button size="sm" variant="secondary" onclick={hide}>
				<EyeOff class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
				{$t('lowcode.forms.secret.reveal.hide')}
			</Button>
		</div>
		<p class="text-meta text-fg-muted" role="status">
			{$t('lowcode.forms.secret.reveal.autoHide', { values: { seconds: secondsLeft } })}
			· {$t('lowcode.forms.secret.reveal.copyNote')}
			{#if copyState === 'failed'}
				· <span class="text-danger">{$t('lowcode.forms.secret.reveal.copyFailed')}</span>
			{/if}
		</p>
	{:else}
		<Button
			size="sm"
			variant="secondary"
			loading={busy}
			loadingLabel={$t('lowcode.forms.secret.reveal.revealing')}
			disabled={block !== null || waitSeconds > 0}
			disabledReason={block === 'not_configured'
				? $t('lowcode.forms.secret.reveal.notConfigured')
				: block === 'insecure_transport'
					? $t('lowcode.forms.secret.reveal.insecureTransport')
					: undefined}
			onclick={reveal}
		>
			<Eye class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
			{waitSeconds > 0
				? $t('lowcode.forms.secret.reveal.retry', { values: { seconds: waitSeconds } })
				: $t('lowcode.forms.secret.reveal.action')}
		</Button>
		{#if waitSeconds > 0}
			<p class="text-meta text-warning" role="status">
				{$t('lowcode.forms.secret.reveal.retryIn', { values: { seconds: waitSeconds } })}
			</p>
		{:else if errorCode}
			<p class="text-meta text-danger" role="alert">{errorText(errorCode)}</p>
		{/if}
	{/if}
	{#if config?.plain_http_allowed}
		<p class="text-meta text-warning">{$t('lowcode.forms.secret.reveal.plainHttpWarning')}</p>
	{/if}
</div>
