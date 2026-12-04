<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import Check from '@lucide/svelte/icons/check';
	import Copy from '@lucide/svelte/icons/copy';
	import CreditCard from '@lucide/svelte/icons/credit-card';
	import Save from '@lucide/svelte/icons/save';
	import ShieldCheck from '@lucide/svelte/icons/shield-check';
	import {
		buildSignedPaymentWebhookUrl,
		listPaymentGateways,
		upsertPaymentGateway,
		validateSecretKey
	} from '#lib/api/extensions-external.js';
	import { copyText } from '#lib/clipboard.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import IconButton from '#lib/ui/icon-button/IconButton.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import Switch from '#lib/ui/switch/Switch.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import {
		buildGatewayCardDrafts,
		PAYMENT_CURRENCIES,
		REAL_PAYMENT_GATEWAYS,
		toggleGatewayCurrency,
		type GatewayCardDraft,
		type PaymentCurrencyCode,
		type RealPaymentProviderKey
	} from './catalog.js';

	interface Props {
		workspaceId: string;
		projectId: string;
	}

	let { workspaceId, projectId }: Props = $props();

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let drafts = $state<Record<RealPaymentProviderKey, GatewayCardDraft>>(buildGatewayCardDrafts([]));
	let savingProvider = $state<RealPaymentProviderKey | null>(null);
	let secretKeyErrors = $state<Partial<Record<RealPaymentProviderKey, string>>>({});
	let copiedProvider = $state<RealPaymentProviderKey | null>(null);

	const webhookOrigin = $derived(typeof window !== 'undefined' ? window.location.origin : '');

	async function loadGateways(): Promise<void> {
		loading = true;
		loadError = null;
		const res = await listPaymentGateways(workspaceId, projectId);
		loading = false;
		if (res.code !== 0 || !res.data) {
			loadError = describeResult(res);
			return;
		}
		drafts = buildGatewayCardDrafts(res.data.gateways ?? []);
		secretKeyErrors = {};
	}

	function handleToggleCurrency(provider: RealPaymentProviderKey, code: PaymentCurrencyCode): void {
		const current = drafts[provider];
		drafts[provider] = {
			...current,
			supported_currencies: toggleGatewayCurrency(current.supported_currencies, code)
		};
	}

	async function copyWebhookUrl(provider: RealPaymentProviderKey): Promise<void> {
		const url = buildSignedPaymentWebhookUrl(workspaceId, provider, webhookOrigin);
		if (await copyText(url)) {
			copiedProvider = provider;
			toast.success($t('payments.webhookCopied'));
			setTimeout(() => {
				if (copiedProvider === provider) copiedProvider = null;
			}, 1800);
		}
	}

	async function handleSaveGateway(provider: RealPaymentProviderKey): Promise<void> {
		if (savingProvider) return;
		const draft = drafts[provider];
		const trimmedSecret = draft.webhook_secret_key.trim();
		if (trimmedSecret && !validateSecretKey(trimmedSecret)) {
			secretKeyErrors = {
				...secretKeyErrors,
				[provider]: $t('payments.secretKeyInvalid')
			};
			return;
		}
		secretKeyErrors = { ...secretKeyErrors, [provider]: undefined };

		savingProvider = provider;
		const res = await upsertPaymentGateway(workspaceId, projectId, {
			provider_key: provider,
			display_name: draft.display_name.trim() || provider,
			installation_id: draft.installation_id,
			supported_currencies: draft.supported_currencies,
			supported_regions: draft.supported_regions,
			enabled: draft.enabled,
			webhook_secret_key: trimmedSecret || null,
			config: {}
		});
		savingProvider = null;

		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}

		const saved = res.data;
		drafts[provider] = {
			provider_key: provider,
			display_name: saved.display_name,
			enabled: saved.enabled,
			supported_currencies: [...saved.supported_currencies],
			supported_regions: [...saved.supported_regions],
			webhook_secret_key: saved.webhook_secret_key ?? '',
			installation_id: saved.installation_id,
			configured: true,
			updated_at: saved.updated_at
		};
		toast.success($t('payments.savedToast', { values: { name: saved.display_name } }));
	}

	$effect(() => {
		void workspaceId;
		void projectId;
		void loadGateways();
	});
</script>

<section class="payments-card" data-testid="payment-gateways-panel">
	<header class="card-head">
		<div class="head-title">
			<CreditCard size={18} aria-hidden="true" />
			<h2>{$t('payments.title')}</h2>
		</div>
		<p class="card-desc">{$t('payments.subtitle')}</p>
	</header>

	<TipBar tone="neutral">
		<span class="atomic-note">
			<ShieldCheck size={15} aria-hidden="true" />
			<span>{$t('payments.atomicGuarantee')}</span>
		</span>
	</TipBar>

	{#if loading}
		<StateBlock kind="loading" thing={$t('payments.thing')} />
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			thing={$t('payments.thing')}
			message={loadError}
			action={{ run: () => void loadGateways() }}
		/>
	{:else}
		<div class="gateway-grid">
			{#each REAL_PAYMENT_GATEWAYS as meta (meta.provider_key)}
				{@const draft = drafts[meta.provider_key]}
				{@const webhookUrl = buildSignedPaymentWebhookUrl(
					workspaceId,
					meta.provider_key,
					webhookOrigin
				)}
				<article class="gateway-card" data-testid={`payment-gateway-card-${meta.provider_key}`}>
					<div class="gateway-head">
						<div class="gateway-meta">
							<div class="gateway-title-row">
								<h3>{$t(meta.nameKey)}</h3>
								<StatusChip
									tone={draft.enabled ? 'success' : draft.configured ? 'warning' : 'neutral'}
								>
									{draft.enabled
										? $t('payments.statusEnabled')
										: draft.configured
											? $t('payments.statusDisabled')
											: $t('payments.statusUnconfigured')}
								</StatusChip>
							</div>
							<p class="gateway-desc">{$t(meta.descKey)}</p>
							<div class="region-row">
								{#each draft.supported_regions as region (region)}
									<span class="region-tag">{region}</span>
								{/each}
								<span class="sig-tag">{$t(meta.signatureSchemeKey)}</span>
							</div>
						</div>

						<Switch
							bind:checked={draft.enabled}
							aria-label={$t('payments.enableAria', { values: { name: $t(meta.nameKey) } })}
						/>
					</div>

					<div class="field-block">
						<span class="field-label">{$t('payments.currenciesLabel')}</span>
						<div class="currency-row" role="group" aria-label={$t('payments.currenciesLabel')}>
							{#each PAYMENT_CURRENCIES as code (code)}
								{@const selected = draft.supported_currencies.includes(code)}
								<button
									type="button"
									aria-pressed={selected}
									class="currency-pill"
									class:selected
									onclick={() => handleToggleCurrency(meta.provider_key, code)}
								>
									{code}
								</button>
							{/each}
						</div>
					</div>

					<TextField
						label={$t('payments.secretKeyLabel')}
						placeholder={meta.defaultWebhookSecretKey}
						helper={$t('payments.secretKeyHelper')}
						error={secretKeyErrors[meta.provider_key]}
						bind:value={draft.webhook_secret_key}
						autocomplete="off"
						oninput={() => {
							secretKeyErrors = { ...secretKeyErrors, [meta.provider_key]: undefined };
						}}
					/>

					<div class="field-block">
						<span class="field-label">{$t('payments.webhookUrlLabel')}</span>
						<div class="webhook-box">
							<code class="webhook-code">{webhookUrl}</code>
							<IconButton
								icon={copiedProvider === meta.provider_key ? Check : Copy}
								label={$t('payments.copyWebhook')}
								onclick={() => void copyWebhookUrl(meta.provider_key)}
							/>
						</div>
					</div>

					<div class="card-footer">
						<Button
							variant="primary"
							size="sm"
							loading={savingProvider === meta.provider_key}
							onclick={() => void handleSaveGateway(meta.provider_key)}
							data-testid={`payment-gateway-save-${meta.provider_key}`}
						>
							<Save size={14} aria-hidden="true" />
							{$t('payments.saveAction')}
						</Button>
					</div>
				</article>
			{/each}
		</div>
	{/if}
</section>

<style>
	.payments-card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.card-head {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-1);
	}
	.head-title {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		color: var(--rf-text);
	}
	h2 {
		margin: 0;
		font-size: var(--rf-size-subhead);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.card-desc {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.atomic-note {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.gateway-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(22rem, 1fr));
		gap: var(--rf-space-4);
	}
	.gateway-card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
		padding: var(--rf-space-5);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-bg);
	}
	.gateway-head {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--rf-space-3);
	}
	.gateway-meta {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-1);
		min-width: 0;
	}
	.gateway-title-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-2);
	}
	h3 {
		margin: 0;
		font-size: var(--rf-size-body);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.gateway-desc {
		margin: 0;
		font-size: var(--rf-size-meta);
		color: var(--rf-secondary);
	}
	.region-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-1);
		margin-top: var(--rf-space-1);
	}
	.region-tag,
	.sig-tag {
		padding: 2px var(--rf-space-2);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-xs);
		background: var(--rf-surface-white);
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
	.field-block {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.field-label {
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.currency-row {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-1);
	}
	.currency-pill {
		padding: var(--rf-space-1) var(--rf-space-2);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-full);
		background: var(--rf-surface-white);
		color: var(--rf-secondary);
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
		font-size: var(--rf-size-meta);
		font-weight: var(--rf-weight-medium);
		cursor: pointer;
	}
	.currency-pill.selected {
		border-color: var(--rf-primary);
		background: var(--rf-primary);
		color: var(--rf-on-primary);
	}
	.webhook-box {
		display: flex;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-2);
		min-height: var(--rf-control-height);
		padding: var(--rf-space-1) var(--rf-space-2) var(--rf-space-1) var(--rf-space-3);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-input);
		background: var(--rf-surface-white);
	}
	.webhook-code {
		overflow-x: auto;
		white-space: nowrap;
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
		font-size: var(--rf-size-meta);
		color: var(--rf-text);
	}
	.card-footer {
		display: flex;
		justify-content: flex-end;
		margin-top: auto;
	}
</style>
