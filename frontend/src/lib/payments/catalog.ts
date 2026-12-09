import type { PaymentGatewayConfig, PaymentProviderKey } from '#lib/api/extensions-external.js';

export type RealPaymentProviderKey = Exclude<PaymentProviderKey, 'mock'>;

export const PAYMENT_CURRENCIES = ['USD', 'CNY', 'EUR', 'GBP', 'JPY', 'SGD', 'AED', 'KWD'] as const;
export type PaymentCurrencyCode = (typeof PAYMENT_CURRENCIES)[number];

export interface PaymentGatewayCatalogItem {
	provider_key: RealPaymentProviderKey;
	nameKey: string;
	descKey: string;
	signatureSchemeKey: string;
	defaultDisplayName: string;
	defaultRegions: readonly string[];
	defaultCurrencies: readonly PaymentCurrencyCode[];
	defaultWebhookSecretKey: string;
}

export const REAL_PAYMENT_GATEWAYS: readonly PaymentGatewayCatalogItem[] = [
	{
		provider_key: 'stripe',
		nameKey: 'payments.providers.stripe.name',
		descKey: 'payments.providers.stripe.desc',
		signatureSchemeKey: 'payments.providers.stripe.signature',
		defaultDisplayName: 'Stripe',
		defaultRegions: ['global', 'na', 'eu'],
		defaultCurrencies: ['USD', 'EUR', 'GBP', 'SGD'],
		defaultWebhookSecretKey: 'stripe_webhook_secret'
	},
	{
		provider_key: 'adyen',
		nameKey: 'payments.providers.adyen.name',
		descKey: 'payments.providers.adyen.desc',
		signatureSchemeKey: 'payments.providers.adyen.signature',
		defaultDisplayName: 'Adyen',
		defaultRegions: ['eu', 'global'],
		defaultCurrencies: ['EUR', 'GBP', 'USD'],
		defaultWebhookSecretKey: 'adyen_hmac_key'
	},
	{
		provider_key: 'wechat',
		nameKey: 'payments.providers.wechat.name',
		descKey: 'payments.providers.wechat.desc',
		signatureSchemeKey: 'payments.providers.wechat.signature',
		defaultDisplayName: 'WeChat Pay',
		defaultRegions: ['cn'],
		defaultCurrencies: ['CNY'],
		defaultWebhookSecretKey: 'wechat_pay_api_v3_key'
	},
	{
		provider_key: 'alipay',
		nameKey: 'payments.providers.alipay.name',
		descKey: 'payments.providers.alipay.desc',
		signatureSchemeKey: 'payments.providers.alipay.signature',
		defaultDisplayName: 'Alipay',
		defaultRegions: ['cn'],
		defaultCurrencies: ['CNY'],
		defaultWebhookSecretKey: 'alipay_public_key'
	}
] as const;

export interface GatewayCardDraft {
	provider_key: RealPaymentProviderKey;
	display_name: string;
	enabled: boolean;
	supported_currencies: string[];
	supported_regions: string[];
	webhook_secret_key: string;
	installation_id: string | null;
	configured: boolean;
	updated_at: string | null;
}

/**
 * Merges persisted `payment_gateway_configs` rows into editable drafts for all 4 real gateways.
 */
export function buildGatewayCardDrafts(
	rows: readonly PaymentGatewayConfig[]
): Record<RealPaymentProviderKey, GatewayCardDraft> {
	const byProvider = new Map<string, PaymentGatewayConfig>();
	for (const row of rows) {
		byProvider.set(row.provider_key, row);
	}

	const drafts = {} as Record<RealPaymentProviderKey, GatewayCardDraft>;
	for (const meta of REAL_PAYMENT_GATEWAYS) {
		const saved = byProvider.get(meta.provider_key);
		drafts[meta.provider_key] = {
			provider_key: meta.provider_key,
			display_name: saved?.display_name ?? meta.defaultDisplayName,
			enabled: saved?.enabled ?? false,
			supported_currencies:
				saved && saved.supported_currencies.length > 0
					? [...saved.supported_currencies]
					: [...meta.defaultCurrencies],
			supported_regions:
				saved && saved.supported_regions.length > 0
					? [...saved.supported_regions]
					: [...meta.defaultRegions],
			webhook_secret_key: saved?.webhook_secret_key ?? meta.defaultWebhookSecretKey,
			installation_id: saved?.installation_id ?? null,
			configured: Boolean(saved),
			updated_at: saved?.updated_at ?? null
		};
	}
	return drafts;
}

/**
 * Toggles an ISO-4217 currency in a gateway's supported currency list, keeping at least one code.
 */
export function toggleGatewayCurrency(
	current: readonly string[],
	code: PaymentCurrencyCode
): string[] {
	const normalized = code.toUpperCase();
	if (current.includes(normalized)) {
		if (current.length <= 1) return [...current];
		return current.filter((item) => item !== normalized);
	}
	return [...current, normalized];
}
