<svelte:options runes />

<script lang="ts">
	import { locale, t } from 'svelte-i18n';
	import ArrowRightLeft from '@lucide/svelte/icons/arrow-right-left';
	import Globe from '@lucide/svelte/icons/globe';
	import Plus from '@lucide/svelte/icons/plus';
	import Save from '@lucide/svelte/icons/save';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import {
		deleteExchangeRate,
		getWorkspaceGlobalSettings,
		listExchangeRates,
		updateWorkspaceGlobalSettings,
		upsertExchangeRate,
		type ExchangeRate
	} from '#lib/api/enterprise.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Segmented from '#lib/ui/segmented/Segmented.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import {
		ALL_CURATED_TIMEZONES,
		SUPPORTED_CURRENCIES,
		TIMEZONE_GROUPS,
		convertMinorWithRate,
		formatMinorCurrency,
		getCurrencyMinorUnits,
		type CurrencyMode
	} from './global.js';

	interface Props {
		workspaceId: string;
	}

	let { workspaceId }: Props = $props();

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let savingSettings = $state(false);
	let savingRate = $state(false);
	let deletingRateId = $state<string | null>(null);

	let defaultTimezone = $state('UTC');
	let baseCurrency = $state('USD');
	let currencyMode = $state<CurrencyMode>('fixed');
	let exchangeRates = $state<ExchangeRate[]>([]);

	let quoteCurrency = $state('JPY');
	let rateInput = $state('');
	let rateError = $state<string | undefined>(undefined);

	const activeLocale = $derived($locale || 'en-US');
	const hasCustomZone = $derived(
		Boolean(defaultTimezone && !ALL_CURATED_TIMEZONES.includes(defaultTimezone))
	);
	const modeOptions = $derived([
		{ value: 'fixed' as const, label: $t('enterprise.global.modeFixed') },
		{ value: 'dynamic' as const, label: $t('enterprise.global.modeDynamic') }
	]);

	const sampleJpy = $derived(formatMinorCurrency(15000, 'JPY', activeLocale));
	const sampleUsd = $derived(formatMinorCurrency(10000, 'USD', activeLocale));
	const sampleKwd = $derived(formatMinorCurrency(30750, 'KWD', activeLocale));

	async function loadAll(): Promise<void> {
		loading = true;
		loadError = null;
		const [settingsRes, ratesRes] = await Promise.all([
			getWorkspaceGlobalSettings(workspaceId),
			listExchangeRates(workspaceId)
		]);
		loading = false;
		if (settingsRes.code !== 0 || !settingsRes.data) {
			loadError = describeResult(settingsRes);
			return;
		}
		defaultTimezone = settingsRes.data.default_timezone || 'UTC';
		baseCurrency = settingsRes.data.base_currency || 'USD';
		currencyMode = settingsRes.data.currency_mode === 'dynamic' ? 'dynamic' : 'fixed';
		if (quoteCurrency === baseCurrency) {
			quoteCurrency = baseCurrency === 'JPY' ? 'USD' : 'JPY';
		}

		if (ratesRes.code === 0 && ratesRes.data) {
			exchangeRates = ratesRes.data.items ?? [];
		} else {
			exchangeRates = [];
		}
	}

	async function handleSaveSettings(): Promise<void> {
		if (savingSettings) return;
		savingSettings = true;
		const res = await updateWorkspaceGlobalSettings(workspaceId, {
			default_timezone: defaultTimezone,
			base_currency: baseCurrency,
			currency_mode: currencyMode
		});
		savingSettings = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		defaultTimezone = res.data.default_timezone;
		baseCurrency = res.data.base_currency;
		currencyMode = res.data.currency_mode;
		toast.success($t('enterprise.global.settingsSaved'));
	}

	async function handleUpsertRate(): Promise<void> {
		if (savingRate) return;
		rateError = undefined;
		if (quoteCurrency === baseCurrency) {
			rateError = $t('enterprise.global.fxSameCurrency');
			return;
		}
		const numericRate = Number(rateInput.trim());
		if (!rateInput.trim() || !Number.isFinite(numericRate) || numericRate <= 0) {
			rateError = $t('enterprise.global.fxInvalidRate');
			return;
		}

		savingRate = true;
		const res = await upsertExchangeRate(workspaceId, {
			base_currency: baseCurrency,
			quote_currency: quoteCurrency,
			rate: rateInput.trim()
		});
		savingRate = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		const saved = res.data;
		const exists = exchangeRates.some((item) => item.id === saved.id);
		exchangeRates = exists
			? exchangeRates.map((item) => (item.id === saved.id ? saved : item))
			: [saved, ...exchangeRates];
		rateInput = '';
		toast.success(
			$t('enterprise.global.fxSaved', {
				values: { base: saved.base_currency, quote: saved.quote_currency }
			})
		);
	}

	async function handleDeleteRate(rate: ExchangeRate): Promise<void> {
		if (deletingRateId) return;
		deletingRateId = rate.id;
		const res = await deleteExchangeRate(workspaceId, rate.id);
		deletingRateId = null;
		if (res.code !== 0) {
			toast.error(describeResult(res));
			return;
		}
		exchangeRates = exchangeRates.filter((item) => item.id !== rate.id);
		toast.success($t('enterprise.global.fxDeleted'));
	}

	function formatRatePreview(rate: ExchangeRate): string {
		const baseDecimals = getCurrencyMinorUnits(rate.base_currency);
		const sampleBaseMinor = 100 * 10 ** baseDecimals;
		const convertedMinor = convertMinorWithRate(
			sampleBaseMinor,
			rate.base_currency,
			rate.quote_currency,
			rate.rate
		);
		const left = formatMinorCurrency(sampleBaseMinor, rate.base_currency, activeLocale);
		if (convertedMinor === null) return left;
		const right = formatMinorCurrency(convertedMinor, rate.quote_currency, activeLocale);
		return `${left} = ${right}`;
	}

	function formatTimestamp(iso: string): string {
		const date = new Date(iso);
		if (Number.isNaN(date.getTime())) return iso;
		try {
			return new Intl.DateTimeFormat(activeLocale, {
				dateStyle: 'medium',
				timeStyle: 'short'
			}).format(date);
		} catch {
			return iso;
		}
	}

	$effect(() => {
		void workspaceId;
		void loadAll();
	});
</script>

<section class="enterprise-card" data-testid="global-settings-panel">
	<header class="card-head">
		<div class="head-title">
			<Globe size={18} aria-hidden="true" />
			<h2>{$t('enterprise.global.title')}</h2>
		</div>
		<p class="card-desc">{$t('enterprise.global.subtitle')}</p>
	</header>

	{#if loading}
		<StateBlock kind="loading" thing={$t('enterprise.global.thing')} />
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			thing={$t('enterprise.global.thing')}
			message={loadError}
			action={{ run: () => void loadAll() }}
		/>
	{:else}
		<div class="settings-grid">
			<div class="field-block">
				<label class="field-label" for="ws-default-timezone">
					{$t('enterprise.global.defaultTimezoneLabel')}
				</label>
				<select
					id="ws-default-timezone"
					class="select-control"
					bind:value={defaultTimezone}
					data-testid="ws-default-timezone-select"
				>
					{#if hasCustomZone}
						<option value={defaultTimezone}>{defaultTimezone}</option>
					{/if}
					{#each TIMEZONE_GROUPS as group (group.regionKey)}
						<optgroup label={$t(`enterprise.regions.${group.regionKey}`)}>
							{#each group.zones as zone (zone)}
								<option value={zone}>{zone}</option>
							{/each}
						</optgroup>
					{/each}
				</select>
			</div>

			<div class="field-block">
				<label class="field-label" for="ws-base-currency">
					{$t('enterprise.global.baseCurrencyLabel')}
				</label>
				<select
					id="ws-base-currency"
					class="select-control"
					bind:value={baseCurrency}
					data-testid="ws-base-currency-select"
				>
					{#each SUPPORTED_CURRENCIES as cur (cur.code)}
						<option value={cur.code}>
							{cur.code} ({cur.symbol} · {$t('enterprise.global.decimalMeta', {
								values: { count: cur.minorUnits }
							})})
						</option>
					{/each}
				</select>
			</div>

			<div class="field-block full-span">
				<span class="field-label">{$t('enterprise.global.currencyModeLabel')}</span>
				<Segmented
					options={modeOptions}
					bind:value={currencyMode}
					label={$t('enterprise.global.currencyModeLabel')}
					width="fill"
				/>
			</div>
		</div>

		<div class="section-actions">
			<Button
				variant="primary"
				size="sm"
				loading={savingSettings}
				onclick={() => void handleSaveSettings()}
				data-testid="save-global-settings-btn"
			>
				<Save size={14} aria-hidden="true" />
				{$t('enterprise.global.saveSettings')}
			</Button>
		</div>

		<hr class="divider" />

		<div class="fx-section">
			<div class="fx-head">
				<div class="head-title">
					<ArrowRightLeft size={16} aria-hidden="true" />
					<h3>{$t('enterprise.global.fxTitle')}</h3>
				</div>
				<p class="card-desc">{$t('enterprise.global.fxDesc')}</p>
			</div>

			<TipBar tone="neutral">
				{$t('enterprise.global.fxPrecisionNote', {
					values: { jpy: sampleJpy, usd: sampleUsd, kwd: sampleKwd }
				})}
			</TipBar>

			<form
				class="fx-form"
				onsubmit={(e) => {
					e.preventDefault();
					void handleUpsertRate();
				}}
			>
				<div class="field-block">
					<label class="field-label" for="fx-quote-currency">
						{$t('enterprise.global.fxQuoteLabel')}
					</label>
					<select
						id="fx-quote-currency"
						class="select-control"
						bind:value={quoteCurrency}
						data-testid="fx-quote-currency-select"
					>
						{#each SUPPORTED_CURRENCIES as cur (cur.code)}
							<option value={cur.code}>
								{cur.code} ({$t('enterprise.global.decimalMeta', {
									values: { count: cur.minorUnits }
								})})
							</option>
						{/each}
					</select>
				</div>

				<TextField
					label={$t('enterprise.global.fxRateLabel')}
					placeholder={$t('enterprise.global.fxRatePlaceholder')}
					error={rateError}
					bind:value={rateInput}
					inputmode="decimal"
					oninput={() => {
						rateError = undefined;
					}}
				/>

				<div class="fx-submit">
					<Button
						variant="secondary"
						size="sm"
						type="submit"
						loading={savingRate}
						data-testid="fx-upsert-btn"
					>
						<Plus size={14} aria-hidden="true" />
						{$t('enterprise.global.fxAddButton')}
					</Button>
				</div>
			</form>

			{#if exchangeRates.length === 0}
				<div class="empty-box">{$t('enterprise.global.fxEmpty')}</div>
			{:else}
				<div class="table-wrap">
					<table class="fx-table">
						<thead>
							<tr>
								<th>{$t('enterprise.global.fxBaseLabel')}</th>
								<th>{$t('enterprise.global.fxQuoteLabel')}</th>
								<th>{$t('enterprise.global.fxRateLabel')}</th>
								<th>{$t('enterprise.global.fxPreviewLabel')}</th>
								<th>{$t('enterprise.global.fxEffectiveLabel')}</th>
								<th class="col-end">{$t('enterprise.global.fxActionsLabel')}</th>
							</tr>
						</thead>
						<tbody>
							{#each exchangeRates as item (item.id)}
								<tr>
									<td class="mono">{item.base_currency}</td>
									<td>
										<span class="mono">{item.quote_currency}</span>
										<StatusChip tone="neutral">
											{$t('enterprise.global.decimalMeta', {
												values: { count: getCurrencyMinorUnits(item.quote_currency) }
											})}
										</StatusChip>
									</td>
									<td class="mono tabular">{item.rate}</td>
									<td class="mono tabular">{formatRatePreview(item)}</td>
									<td class="muted">{formatTimestamp(item.effective_at)}</td>
									<td class="col-end">
										<Button
											variant="danger-quiet"
											size="sm"
											loading={deletingRateId === item.id}
											onclick={() => void handleDeleteRate(item)}
										>
											<Trash2 size={14} aria-hidden="true" />
											{$t('enterprise.global.fxDeleteButton')}
										</Button>
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				</div>
			{/if}
		</div>
	{/if}
</section>

<style>
	.enterprise-card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.card-head,
	.fx-head {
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
	h3 {
		margin: 0;
		font-size: var(--rf-size-body);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.card-desc {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.settings-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(16rem, 1fr));
		gap: var(--rf-space-4);
	}
	.full-span {
		grid-column: 1 / -1;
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
	.select-control {
		width: 100%;
		height: var(--rf-field-height);
		padding-inline: var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-input-border);
		border-radius: var(--rf-radius-input);
		background: var(--rf-input);
		color: var(--rf-text);
		font: inherit;
		font-size: var(--rf-size-body);
	}
	.select-control:focus-visible {
		outline: var(--rf-border-width-focus) solid var(--rf-focus);
		outline-offset: -1px;
	}
	.section-actions {
		display: flex;
		justify-content: flex-end;
	}
	.divider {
		border: 0;
		border-top: var(--rf-border-width) solid var(--rf-line);
		margin: 0;
	}
	.fx-section {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
	}
	.fx-form {
		display: grid;
		grid-template-columns: minmax(11rem, 1fr) minmax(12rem, 1.2fr) auto;
		gap: var(--rf-space-3);
		align-items: end;
	}
	@media (max-width: 720px) {
		.fx-form {
			grid-template-columns: 1fr;
		}
	}
	.fx-submit {
		display: flex;
		align-items: flex-end;
	}
	.empty-box {
		padding: var(--rf-space-5);
		border: var(--rf-border-width) dashed var(--rf-line-strong);
		border-radius: var(--rf-radius-card);
		text-align: center;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.table-wrap {
		overflow-x: auto;
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
	}
	.fx-table {
		width: 100%;
		border-collapse: collapse;
		font-size: var(--rf-size-secondary);
	}
	.fx-table th,
	.fx-table td {
		padding: var(--rf-space-3) var(--rf-space-4);
		border-bottom: var(--rf-border-width) solid var(--rf-line);
		text-align: start;
		vertical-align: middle;
	}
	.fx-table tbody tr:last-child td {
		border-bottom: 0;
	}
	.fx-table th {
		background: var(--rf-bg);
		color: var(--rf-secondary);
		font-weight: var(--rf-weight-medium);
		font-size: var(--rf-size-meta);
	}
	.col-end {
		text-align: end;
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
	.tabular {
		font-variant-numeric: tabular-nums;
	}
	.muted {
		color: var(--rf-secondary);
		font-size: var(--rf-size-meta);
	}
</style>
