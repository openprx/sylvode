import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
	buildMaskedSecretRows,
	buildSignedPaymentWebhookUrl,
	canReplayJob,
	jobStatusTone,
	parseEgressPathPrefixes,
	validateEgressHost,
	validateSecretKey,
	type PaymentGatewayConfig,
	type SecretMetadata
} from '../../src/lib/api/extensions-external';
import {
	buildGatewayCardDrafts,
	PAYMENT_CURRENCIES,
	REAL_PAYMENT_GATEWAYS,
	toggleGatewayCurrency
} from '../../src/lib/payments/catalog';
import {
	buildAssemblyPreflightView,
	parseAssemblyBlueprintJson,
	SAMPLE_ASSEMBLY_BLUEPRINT,
	type AssemblyDraft
} from '../../src/lib/api/assemblies';

// ---------------------------------------------------------------------------
// 1. Egress host & path prefix client-side validation
// ---------------------------------------------------------------------------

test('validateEgressHost accepts normalized exact public DNS hosts', () => {
	assert.deepEqual(validateEgressHost('API.Stripe.COM'), { ok: true, host: 'api.stripe.com' });
	assert.deepEqual(validateEgressHost('  checkout-test.adyen.com  '), {
		ok: true,
		host: 'checkout-test.adyen.com'
	});
});

test('validateEgressHost rejects schemes, wildcards, IPs, ports/paths, and local hosts', () => {
	assert.deepEqual(validateEgressHost(''), { ok: false, reason: 'empty' });
	assert.deepEqual(validateEgressHost('http://api.stripe.com'), {
		ok: false,
		reason: 'scheme_not_allowed'
	});
	assert.deepEqual(validateEgressHost('https://api.stripe.com'), {
		ok: false,
		reason: 'scheme_not_allowed'
	});
	assert.deepEqual(validateEgressHost('*.stripe.com'), {
		ok: false,
		reason: 'wildcard_not_allowed'
	});
	assert.deepEqual(validateEgressHost('api.stripe.com:443'), {
		ok: false,
		reason: 'port_or_path_not_allowed'
	});
	assert.deepEqual(validateEgressHost('api.stripe.com/v1/charges'), {
		ok: false,
		reason: 'port_or_path_not_allowed'
	});
	assert.deepEqual(validateEgressHost('169.254.169.254'), {
		ok: false,
		reason: 'ip_literal_not_allowed'
	});
	assert.deepEqual(validateEgressHost('127.0.0.1'), {
		ok: false,
		reason: 'ip_literal_not_allowed'
	});
	assert.deepEqual(validateEgressHost('localhost'), {
		ok: false,
		reason: 'private_or_local_host'
	});
	assert.deepEqual(validateEgressHost('db.internal'), {
		ok: false,
		reason: 'private_or_local_host'
	});
	assert.deepEqual(validateEgressHost('printer.local'), {
		ok: false,
		reason: 'private_or_local_host'
	});
	assert.deepEqual(validateEgressHost('-bad.example.com'), {
		ok: false,
		reason: 'invalid_label'
	});
});

test('parseEgressPathPrefixes normalizes valid prefixes and rejects traversal/query', () => {
	assert.deepEqual(parseEgressPathPrefixes(''), { ok: true, prefixes: ['/'] });
	assert.deepEqual(parseEgressPathPrefixes('/v1/charges, /v1/payment_intents, /v1/charges'), {
		ok: true,
		prefixes: ['/v1/charges', '/v1/payment_intents']
	});
	assert.deepEqual(parseEgressPathPrefixes('v1/charges'), {
		ok: false,
		invalidPrefix: 'v1/charges'
	});
	assert.deepEqual(parseEgressPathPrefixes('/v1/../secret'), {
		ok: false,
		invalidPrefix: '/v1/../secret'
	});
	assert.deepEqual(parseEgressPathPrefixes('/v1/charges?a=1'), {
		ok: false,
		invalidPrefix: '/v1/charges?a=1'
	});
});

// ---------------------------------------------------------------------------
// 2. Secret key validation, masked secret state, and job replay guards
// ---------------------------------------------------------------------------

test('validateSecretKey matches backend ^[a-z][a-z0-9_]{1,63}$ constraint', () => {
	assert.equal(validateSecretKey('stripe_api_key'), true);
	assert.equal(validateSecretKey('k1'), true);
	assert.equal(validateSecretKey('A_UPPER'), false);
	assert.equal(validateSecretKey('1digit'), false);
	assert.equal(validateSecretKey('a'), false);
	assert.equal(validateSecretKey('bad-dash'), false);
});

test('buildMaskedSecretRows merges declared and stored metadata without plaintext fields', () => {
	const stored: SecretMetadata[] = [
		{
			secret_key: 'stripe_webhook_secret',
			key_id: 'k1',
			updated_by: 'u-1',
			created_at: '2026-12-04T00:00:00Z',
			updated_at: '2026-12-04T01:00:00Z'
		}
	];
	const rows = buildMaskedSecretRows(stored, ['stripe_api_key', 'stripe_webhook_secret']);
	assert.equal(rows.length, 2);
	assert.deepEqual(rows[0], {
		secret_key: 'stripe_api_key',
		configured: false,
		key_id: null,
		updated_at: null,
		created_at: null,
		declared: true
	});
	assert.deepEqual(rows[1], {
		secret_key: 'stripe_webhook_secret',
		configured: true,
		key_id: 'k1',
		updated_at: '2026-12-04T01:00:00Z',
		created_at: '2026-12-04T00:00:00Z',
		declared: true
	});
	for (const row of rows) {
		assert.equal('value' in row, false);
		assert.equal('ciphertext' in row, false);
	}
});

test('canReplayJob and jobStatusTone enforce backend replay policy', () => {
	assert.equal(canReplayJob('failed'), true);
	assert.equal(canReplayJob('dead_letter'), true);
	assert.equal(canReplayJob('pending'), false);
	assert.equal(canReplayJob('running'), false);
	assert.equal(canReplayJob('completed'), false);

	assert.equal(jobStatusTone('completed'), 'success');
	assert.equal(jobStatusTone('pending'), 'warning');
	assert.equal(jobStatusTone('running'), 'warning');
	assert.equal(jobStatusTone('failed'), 'danger');
	assert.equal(jobStatusTone('dead_letter'), 'danger');
});

// ---------------------------------------------------------------------------
// 3. Payment gateway catalog, currency metadata, and webhook URLs
// ---------------------------------------------------------------------------

test('REAL_PAYMENT_GATEWAYS and PAYMENT_CURRENCIES cover all 4 providers and 8 ISO currencies', () => {
	assert.deepEqual(
		REAL_PAYMENT_GATEWAYS.map((g) => g.provider_key),
		['stripe', 'adyen', 'wechat', 'alipay']
	);
	assert.deepEqual(
		[...PAYMENT_CURRENCIES],
		['USD', 'CNY', 'EUR', 'GBP', 'JPY', 'SGD', 'AED', 'KWD']
	);

	const stripe = REAL_PAYMENT_GATEWAYS.find((g) => g.provider_key === 'stripe');
	const adyen = REAL_PAYMENT_GATEWAYS.find((g) => g.provider_key === 'adyen');
	const wechat = REAL_PAYMENT_GATEWAYS.find((g) => g.provider_key === 'wechat');
	const alipay = REAL_PAYMENT_GATEWAYS.find((g) => g.provider_key === 'alipay');
	assert.deepEqual(stripe?.defaultRegions, ['global', 'na', 'eu']);
	assert.deepEqual(adyen?.defaultRegions, ['eu', 'global']);
	assert.deepEqual(wechat?.defaultRegions, ['cn']);
	assert.deepEqual(alipay?.defaultRegions, ['cn']);
});

test('buildGatewayCardDrafts merges saved gateway configs and toggleGatewayCurrency keeps >= 1', () => {
	const saved: PaymentGatewayConfig[] = [
		{
			id: 'gw-1',
			workspace_id: 'ws-1',
			project_id: 'proj-1',
			installation_id: null,
			provider_key: 'stripe',
			display_name: 'Stripe EU',
			supported_currencies: ['EUR', 'GBP'],
			supported_regions: ['eu'],
			enabled: true,
			webhook_secret_key: 'stripe_eu_whsec',
			config: {},
			created_at: '2026-12-04T00:00:00Z',
			updated_at: '2026-12-04T02:00:00Z'
		}
	];

	const drafts = buildGatewayCardDrafts(saved);
	assert.equal(drafts.stripe.configured, true);
	assert.equal(drafts.stripe.enabled, true);
	assert.deepEqual(drafts.stripe.supported_currencies, ['EUR', 'GBP']);
	assert.equal(drafts.stripe.webhook_secret_key, 'stripe_eu_whsec');
	assert.equal(drafts.wechat.configured, false);
	assert.equal(drafts.wechat.enabled, false);
	assert.deepEqual(drafts.wechat.supported_currencies, ['CNY']);

	assert.deepEqual(toggleGatewayCurrency(['CNY'], 'CNY'), ['CNY']);
	assert.deepEqual(toggleGatewayCurrency(['CNY'], 'USD'), ['CNY', 'USD']);
	assert.deepEqual(toggleGatewayCurrency(['CNY', 'USD'], 'CNY'), ['USD']);

	assert.equal(
		buildSignedPaymentWebhookUrl('ws-123', 'stripe', 'https://app.sylvode.org/'),
		'https://app.sylvode.org/api/v1/payments/webhooks/ws-123/stripe'
	);
});

// ---------------------------------------------------------------------------
// 4. Stage 3 App Assembly parser & preflight rendering helpers
// ---------------------------------------------------------------------------

test('parseAssemblyBlueprintJson validates sv.assembly.v1 sample and rejects malformed input', () => {
	const ok = parseAssemblyBlueprintJson(JSON.stringify(SAMPLE_ASSEMBLY_BLUEPRINT));
	assert.equal(ok.ok, true);
	if (ok.ok) {
		assert.equal(ok.blueprint.schema, 'sv.assembly.v1');
		assert.equal(ok.blueprint.spaces.length, 2);
		assert.equal(ok.blueprint.forms.length, 2);
		assert.equal(ok.blueprint.payment_provider, 'stripe');
	}

	assert.deepEqual(parseAssemblyBlueprintJson('{bad json'), {
		ok: false,
		reason: 'invalid_json'
	});
	assert.deepEqual(parseAssemblyBlueprintJson('[]'), {
		ok: false,
		reason: 'not_object'
	});
	assert.deepEqual(parseAssemblyBlueprintJson(JSON.stringify({ schema: 'sv.other.v1' })), {
		ok: false,
		reason: 'invalid_schema'
	});
	assert.deepEqual(
		parseAssemblyBlueprintJson(
			JSON.stringify({ schema: 'sv.assembly.v1', title: '  ', spaces: [] })
		),
		{ ok: false, reason: 'title_required' }
	);
	assert.deepEqual(
		parseAssemblyBlueprintJson(
			JSON.stringify({
				schema: 'sv.assembly.v1',
				title: 'Dupes',
				spaces: [
					{ slug: 'shop', name: 'Shop A', node_kind: 'store', modules: [] },
					{ slug: 'shop', name: 'Shop B', node_kind: 'store', modules: [] }
				]
			})
		),
		{ ok: false, reason: 'duplicate_space_slug', detail: 'shop' }
	);
});

test('buildAssemblyPreflightView summarizes counters, public exposure, warnings, and digest', () => {
	const draft: AssemblyDraft = {
		draft_id: 'draft-1',
		status: 'pending',
		title: 'Cafe Storefront',
		summary: 'Two spaces with storefront and Stripe',
		created_at: '2026-12-04T12:00:00Z',
		preflight: {
			spaces_count: 2,
			forms_count: 2,
			mounts_count: 6,
			links_count: 1,
			public_exposure: {
				has_public_sites: true,
				public_modules: ['site'],
				requested_payment_provider: 'stripe'
			},
			warnings: ['Space downtown-store mounts a public site module.'],
			digest: 'abcdef0123456789fedcba'
		},
		blueprint: SAMPLE_ASSEMBLY_BLUEPRINT
	};

	const view = buildAssemblyPreflightView(draft);
	assert.equal(view.spacesCount, 2);
	assert.equal(view.formsCount, 2);
	assert.equal(view.mountsCount, 6);
	assert.equal(view.linksCount, 1);
	assert.equal(view.hasPublicExposure, true);
	assert.deepEqual(view.publicModules, ['site']);
	assert.equal(view.requestedPaymentProvider, 'stripe');
	assert.equal(view.warningCount, 1);
	assert.equal(view.shortDigest, 'abcdef012345');
	assert.equal(view.isPending, true);
	assert.equal(view.isCommitted, false);
});
