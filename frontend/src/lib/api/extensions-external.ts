import { apiClient, type ApiResult } from './client';

const enc = encodeURIComponent;

export const MAX_SETTINGS_JSON_BYTES = 64 * 1024;
export const ALLOWED_EGRESS_METHODS = ['GET', 'POST', 'PUT', 'PATCH', 'DELETE', 'HEAD'] as const;
export type AllowedEgressMethod = (typeof ALLOWED_EGRESS_METHODS)[number];

export type PluginJobStatus = 'pending' | 'running' | 'completed' | 'failed' | 'dead_letter';

export type PaymentProviderKey = 'stripe' | 'adyen' | 'wechat' | 'alipay' | 'mock';

export interface InstallationSettingsResponse {
	installation_id: string;
	workspace_id: string;
	settings: Record<string, unknown>;
	updated_by: string | null;
	updated_at: string | null;
}

export interface SecretMetadata {
	secret_key: string;
	key_id: string;
	updated_by: string | null;
	created_at: string;
	updated_at: string;
}

export interface SecretListResponse {
	secrets: SecretMetadata[];
}

export interface UpsertSecretBody {
	secret_key: string;
	value: string;
}

export interface DeleteSecretResponse {
	deleted: boolean;
	secret_key: string;
}

export interface EgressGrant {
	id: string;
	workspace_id: string;
	installation_id: string;
	host: string;
	allowed_methods: string[];
	path_prefixes: string[];
	approved_by: string | null;
	approved_at: string;
	revoked_at: string | null;
}

export interface EgressListResponse {
	grants: EgressGrant[];
}

export interface GrantEgressBody {
	host: string;
	allowed_methods?: string[];
	path_prefixes?: string[];
}

export interface RevokeEgressResponse {
	revoked: boolean;
	host: string;
}

export interface PluginJobRun {
	id: string;
	workspace_id: string;
	installation_id: string;
	job_key: string;
	event_type: string;
	idempotency_key: string;
	payload: Record<string, unknown>;
	status: PluginJobStatus;
	attempts: number;
	max_attempts: number;
	next_attempt_at: string;
	last_error: string | null;
	result: unknown | null;
	created_at: string;
	updated_at: string;
}

export interface PluginJobListResponse {
	jobs: PluginJobRun[];
}

export interface ListInstallationJobsQuery {
	status?: PluginJobStatus;
	limit?: number;
}

export interface PaymentGatewayConfig {
	id: string;
	workspace_id: string;
	project_id: string;
	installation_id: string | null;
	provider_key: PaymentProviderKey;
	display_name: string;
	supported_currencies: string[];
	supported_regions: string[];
	enabled: boolean;
	webhook_secret_key: string | null;
	config: Record<string, unknown>;
	created_at: string;
	updated_at: string;
}

export interface PaymentGatewayListResponse {
	gateways: PaymentGatewayConfig[];
}

export interface UpsertPaymentGatewayBody {
	provider_key: PaymentProviderKey;
	display_name: string;
	installation_id?: string | null;
	supported_currencies?: string[];
	supported_regions?: string[];
	enabled?: boolean;
	webhook_secret_key?: string | null;
	config?: Record<string, unknown>;
}

export type EgressHostValidationReason =
	| 'empty'
	| 'too_long'
	| 'scheme_not_allowed'
	| 'wildcard_not_allowed'
	| 'port_or_path_not_allowed'
	| 'ip_literal_not_allowed'
	| 'private_or_local_host'
	| 'invalid_label';

export type EgressHostValidationResult =
	| { ok: true; host: string }
	| { ok: false; reason: EgressHostValidationReason };

const SECRET_KEY_RE = /^[a-z][a-z0-9_]{1,63}$/;
const DNS_LABEL_RE = /^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const IPV4_LITERAL_RE = /^\d{1,3}(?:\.\d{1,3}){3}$/;

/**
 * Mirrors `apps/api/src/extensions/secrets.rs::validate_secret_key` (`^[a-z][a-z0-9_]{1,63}$`).
 */
export function validateSecretKey(raw: string): boolean {
	return SECRET_KEY_RE.test(raw.trim());
}

/**
 * Mirrors `apps/api/src/extensions/http_client.rs::normalize_and_validate_egress_host`:
 * exact lowercase public DNS hostname only (no http/https scheme, wildcards, ports, paths, IP
 * literals, localhost, `.local`, or `.internal`).
 */
export function validateEgressHost(raw: string): EgressHostValidationResult {
	const host = raw.trim().toLowerCase();
	if (!host) return { ok: false, reason: 'empty' };
	if (host.length > 253) return { ok: false, reason: 'too_long' };
	if (/^[a-z][a-z0-9+.-]*:\/\//i.test(host)) {
		return { ok: false, reason: 'scheme_not_allowed' };
	}
	if (host.includes('*')) {
		return { ok: false, reason: 'wildcard_not_allowed' };
	}
	if (
		host.includes(':') ||
		host.includes('/') ||
		host.includes('?') ||
		host.includes('#') ||
		host.includes('@') ||
		host.startsWith('[') ||
		host.endsWith(']')
	) {
		return { ok: false, reason: 'port_or_path_not_allowed' };
	}
	if (IPV4_LITERAL_RE.test(host)) {
		const octets = host.split('.').map((part) => Number.parseInt(part, 10));
		if (octets.every((n) => Number.isFinite(n) && n >= 0 && n <= 255)) {
			return { ok: false, reason: 'ip_literal_not_allowed' };
		}
	}
	if (host === 'localhost' || !host.includes('.')) {
		return { ok: false, reason: 'private_or_local_host' };
	}
	const labels = host.split('.');
	const tld = labels[labels.length - 1];
	if (tld === 'localhost' || tld === 'local' || tld === 'internal') {
		return { ok: false, reason: 'private_or_local_host' };
	}
	for (const label of labels) {
		if (!DNS_LABEL_RE.test(label)) {
			return { ok: false, reason: 'invalid_label' };
		}
	}
	return { ok: true, host };
}

/**
 * Parses comma- or newline-separated path prefixes and validates each starts with `/` with no
 * traversal (`..`), query (`?`), or fragment (`#`).
 */
export function parseEgressPathPrefixes(
	raw: string
): { ok: true; prefixes: string[] } | { ok: false; invalidPrefix: string } {
	const parts = raw
		.split(/[\n,]/)
		.map((s) => s.trim())
		.filter(Boolean);
	if (parts.length === 0) return { ok: true, prefixes: ['/'] };
	const unique: string[] = [];
	for (const prefix of parts) {
		if (
			!prefix.startsWith('/') ||
			prefix.includes('..') ||
			prefix.includes('?') ||
			prefix.includes('#')
		) {
			return { ok: false, invalidPrefix: prefix };
		}
		if (!unique.includes(prefix)) unique.push(prefix);
	}
	return { ok: true, prefixes: unique };
}

/** Masked display view for installation secrets — intentionally never carries plaintext values. */
export interface MaskedSecretRow {
	secret_key: string;
	configured: boolean;
	key_id: string | null;
	updated_at: string | null;
	created_at: string | null;
	declared: boolean;
}

/**
 * Merges declared secret keys (if known from a package manifest) with stored secret metadata.
 * Guaranteed to never include or expose secret values.
 */
export function buildMaskedSecretRows(
	stored: readonly SecretMetadata[],
	declaredKeys: readonly string[] = []
): MaskedSecretRow[] {
	const byKey = new Map<string, MaskedSecretRow>();
	for (const rawKey of declaredKeys) {
		const key = rawKey.trim();
		if (!key) continue;
		byKey.set(key, {
			secret_key: key,
			configured: false,
			key_id: null,
			updated_at: null,
			created_at: null,
			declared: true
		});
	}
	for (const item of stored) {
		const existing = byKey.get(item.secret_key);
		byKey.set(item.secret_key, {
			secret_key: item.secret_key,
			configured: true,
			key_id: item.key_id,
			updated_at: item.updated_at,
			created_at: item.created_at,
			declared: existing?.declared ?? false
		});
	}
	return [...byKey.values()].sort((a, b) => a.secret_key.localeCompare(b.secret_key));
}

/** Returns true only for statuses the backend `replay_job` endpoint allows replaying. */
export function canReplayJob(status: PluginJobStatus): boolean {
	return status === 'failed' || status === 'dead_letter';
}

/** Maps a plugin job status to a semantic `StatusChip` tone. */
export function jobStatusTone(
	status: PluginJobStatus
): 'neutral' | 'success' | 'warning' | 'danger' {
	if (status === 'completed') return 'success';
	if (status === 'running' || status === 'pending') return 'warning';
	return 'danger';
}

/** Builds the public signed payment webhook URL for copy/configuration. */
export function buildSignedPaymentWebhookUrl(
	workspaceId: string,
	providerKey: string,
	origin = ''
): string {
	const cleanOrigin = origin.replace(/\/+$/, '');
	return `${cleanOrigin}/api/v1/payments/webhooks/${enc(workspaceId)}/${enc(providerKey)}`;
}

// ---------------------------------------------------------------------------
// REST endpoints (matching apps/api/src/routes/extensions_external.rs)
// ---------------------------------------------------------------------------

export function getInstallationSettings(
	workspaceId: string,
	installationId: string
): Promise<ApiResult<InstallationSettingsResponse>> {
	return apiClient.get<InstallationSettingsResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/settings`
	);
}

export function putInstallationSettings(
	workspaceId: string,
	installationId: string,
	settings: Record<string, unknown>
): Promise<ApiResult<InstallationSettingsResponse>> {
	return apiClient.put<InstallationSettingsResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/settings`,
		{ settings }
	);
}

export function listInstallationSecrets(
	workspaceId: string,
	installationId: string
): Promise<ApiResult<SecretListResponse>> {
	return apiClient.get<SecretListResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/secrets`
	);
}

export function putInstallationSecret(
	workspaceId: string,
	installationId: string,
	body: UpsertSecretBody
): Promise<ApiResult<SecretMetadata>> {
	return apiClient.put<SecretMetadata>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/secrets`,
		body
	);
}

export function deleteInstallationSecret(
	workspaceId: string,
	installationId: string,
	secretKey: string
): Promise<ApiResult<DeleteSecretResponse>> {
	const qs = new URLSearchParams({ secret_key: secretKey }).toString();
	return apiClient.delete<DeleteSecretResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/secrets?${qs}`
	);
}

export function listInstallationEgress(
	workspaceId: string,
	installationId: string,
	options: { include_revoked?: boolean } = {}
): Promise<ApiResult<EgressListResponse>> {
	const qs = options.include_revoked ? '?include_revoked=true' : '';
	return apiClient.get<EgressListResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/egress${qs}`
	);
}

export function grantInstallationEgress(
	workspaceId: string,
	installationId: string,
	body: GrantEgressBody
): Promise<ApiResult<EgressGrant>> {
	return apiClient.post<EgressGrant>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/egress`,
		body
	);
}

export function revokeInstallationEgress(
	workspaceId: string,
	installationId: string,
	host: string
): Promise<ApiResult<RevokeEgressResponse>> {
	const qs = new URLSearchParams({ host }).toString();
	return apiClient.delete<RevokeEgressResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/egress?${qs}`
	);
}

export function listInstallationJobs(
	workspaceId: string,
	installationId: string,
	query: ListInstallationJobsQuery = {}
): Promise<ApiResult<PluginJobListResponse>> {
	const search = new URLSearchParams();
	if (query.status) search.set('status', query.status);
	if (typeof query.limit === 'number' && Number.isFinite(query.limit)) {
		search.set('limit', String(Math.max(1, Math.min(200, Math.trunc(query.limit)))));
	}
	const qs = search.toString();
	return apiClient.get<PluginJobListResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/jobs${qs ? `?${qs}` : ''}`
	);
}

export function replayInstallationJob(
	workspaceId: string,
	installationId: string,
	jobId: string
): Promise<ApiResult<PluginJobRun>> {
	return apiClient.post<PluginJobRun>(
		`/api/v1/workspaces/${enc(workspaceId)}/installations/${enc(installationId)}/jobs/${enc(jobId)}/replay`,
		{}
	);
}

export function listPaymentGateways(
	workspaceId: string,
	projectId: string
): Promise<ApiResult<PaymentGatewayListResponse>> {
	return apiClient.get<PaymentGatewayListResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/projects/${enc(projectId)}/payment-gateways`
	);
}

export function upsertPaymentGateway(
	workspaceId: string,
	projectId: string,
	body: UpsertPaymentGatewayBody
): Promise<ApiResult<PaymentGatewayConfig>> {
	return apiClient.put<PaymentGatewayConfig>(
		`/api/v1/workspaces/${enc(workspaceId)}/projects/${enc(projectId)}/payment-gateways`,
		body
	);
}

export const extensionsExternalApi = {
	getInstallationSettings,
	putInstallationSettings,
	listInstallationSecrets,
	putInstallationSecret,
	deleteInstallationSecret,
	listInstallationEgress,
	grantInstallationEgress,
	revokeInstallationEgress,
	listInstallationJobs,
	replayInstallationJob,
	listPaymentGateways,
	upsertPaymentGateway
};
