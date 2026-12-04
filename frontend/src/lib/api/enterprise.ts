import { apiClient, type ApiResult } from './client';
import type { User } from './auth';
import type { CurrencyMode, GdprRequestStatus } from '../enterprise/global';

export interface UserTimezoneResponse {
	timezone: string;
}

export interface WorkspaceGlobalSettings {
	workspace_id: string;
	default_timezone: string;
	base_currency: string;
	currency_mode: CurrencyMode;
}

export interface UpdateWorkspaceGlobalSettingsInput {
	default_timezone?: string;
	base_currency?: string;
	currency_mode?: CurrencyMode;
}

export interface ExchangeRate {
	id: string;
	workspace_id: string;
	base_currency: string;
	quote_currency: string;
	rate: string;
	effective_at: string;
	updated_by: string | null;
}

export interface ExchangeRateListResponse {
	items: ExchangeRate[];
}

export interface UpsertExchangeRateInput {
	base_currency: string;
	quote_currency: string;
	rate: string | number;
	effective_at?: string;
}

export interface DeleteEntityResponse {
	deleted: boolean;
	id: string;
}

export type SsoProtocol = 'oidc' | 'saml';

export interface SsoProvider {
	id: string;
	workspace_id: string;
	protocol: SsoProtocol;
	slug: string;
	display_name: string;
	enabled: boolean;
	enforce_sso: boolean;
	issuer_url: string;
	client_id: string | null;
	jwks_uri: string | null;
	authorization_endpoint: string | null;
	token_endpoint: string | null;
	saml_idp_entity_id: string | null;
	saml_sso_url: string | null;
	saml_idp_cert_pem: string | null;
	allowed_domains: string[];
	attribute_map: Record<string, unknown>;
	created_at: string;
	updated_at: string;
}

export interface SsoProviderListResponse {
	items: SsoProvider[];
}

export interface CreateSsoProviderInput {
	protocol: SsoProtocol;
	slug: string;
	display_name: string;
	enabled?: boolean;
	enforce_sso?: boolean;
	issuer_url: string;
	client_id?: string | null;
	jwks_uri?: string | null;
	authorization_endpoint?: string | null;
	token_endpoint?: string | null;
	saml_idp_entity_id?: string | null;
	saml_sso_url?: string | null;
	saml_idp_cert_pem?: string | null;
	allowed_domains?: string[];
	attribute_map?: Record<string, unknown>;
}

export interface UpdateSsoProviderInput {
	protocol?: SsoProtocol;
	slug?: string;
	display_name?: string;
	enabled?: boolean;
	enforce_sso?: boolean;
	issuer_url?: string;
	client_id?: string | null;
	jwks_uri?: string | null;
	authorization_endpoint?: string | null;
	token_endpoint?: string | null;
	saml_idp_entity_id?: string | null;
	saml_sso_url?: string | null;
	saml_idp_cert_pem?: string | null;
	allowed_domains?: string[];
	attribute_map?: Record<string, unknown>;
}

export interface DeprovisionSsoUserResponse {
	workspace_id: string;
	user_id: string;
	sessions_revoked: number;
	oauth_grants_revoked: number;
	sso_identities_removed: number;
	membership_removed: boolean;
	session_version: number;
}

export interface PublicSsoProvider {
	id: string;
	slug: string;
	display_name: string;
	protocol: SsoProtocol;
	enforce_sso: boolean;
}

export interface DiscoverWorkspaceSsoResponse {
	workspace_id: string;
	workspace_slug: string;
	items: PublicSsoProvider[];
}

export interface StartSsoLoginInput {
	redirect_to?: string;
}

export interface StartSsoLoginResponse {
	state: string;
	authorization_url: string;
	protocol: SsoProtocol;
	code_challenge_method: string;
	pkce_verifier?: string | null;
	nonce: string;
	expires_at: string;
}

export interface SsoCallbackInput {
	state: string;
	pkce_verifier?: string;
	id_token?: string;
	saml_response?: string;
}

export interface SsoCallbackResponse {
	user: User;
	tokens: {
		access_token: string;
		refresh_token?: string;
	};
	redirect_to?: string | null;
}

export type GdprRequestKind = 'export' | 'erasure';

export interface GdprRequest {
	id: string;
	workspace_id: string;
	subject_user_id: string;
	requested_by: string;
	request_kind: GdprRequestKind;
	status: GdprRequestStatus;
	export_payload: Record<string, unknown> | null;
	summary: Record<string, unknown>;
	created_at: string;
	completed_at: string | null;
}

export interface GdprRequestListResponse {
	items: GdprRequest[];
}

export interface GdprActionInput {
	subject_user_id?: string;
}

function enc(value: string): string {
	return encodeURIComponent(value);
}

// ---------------------------------------------------------------------------
// Personal Timezone
// ---------------------------------------------------------------------------

export function getMyTimezone(): Promise<ApiResult<UserTimezoneResponse>> {
	return apiClient.get<UserTimezoneResponse>('/api/v1/users/me/timezone');
}

export function updateMyTimezone(timezone: string): Promise<ApiResult<UserTimezoneResponse>> {
	return apiClient.patch<UserTimezoneResponse>('/api/v1/users/me/timezone', { timezone });
}

// ---------------------------------------------------------------------------
// Workspace Global Settings & Exchange Rates
// ---------------------------------------------------------------------------

export function getWorkspaceGlobalSettings(
	workspaceId: string
): Promise<ApiResult<WorkspaceGlobalSettings>> {
	return apiClient.get<WorkspaceGlobalSettings>(
		`/api/v1/workspaces/${enc(workspaceId)}/settings/global`
	);
}

export function updateWorkspaceGlobalSettings(
	workspaceId: string,
	input: UpdateWorkspaceGlobalSettingsInput
): Promise<ApiResult<WorkspaceGlobalSettings>> {
	return apiClient.patch<WorkspaceGlobalSettings>(
		`/api/v1/workspaces/${enc(workspaceId)}/settings/global`,
		input
	);
}

export function listExchangeRates(
	workspaceId: string
): Promise<ApiResult<ExchangeRateListResponse>> {
	return apiClient.get<ExchangeRateListResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/exchange-rates`
	);
}

export function upsertExchangeRate(
	workspaceId: string,
	input: UpsertExchangeRateInput
): Promise<ApiResult<ExchangeRate>> {
	return apiClient.put<ExchangeRate>(
		`/api/v1/workspaces/${enc(workspaceId)}/exchange-rates`,
		input
	);
}

export function deleteExchangeRate(
	workspaceId: string,
	rateId: string
): Promise<ApiResult<DeleteEntityResponse>> {
	return apiClient.delete<DeleteEntityResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/exchange-rates/${enc(rateId)}`
	);
}

// ---------------------------------------------------------------------------
// Enterprise SSO (Admin CRUD, Deprovision, Discovery & Login)
// ---------------------------------------------------------------------------

export function listSsoProviders(workspaceId: string): Promise<ApiResult<SsoProviderListResponse>> {
	return apiClient.get<SsoProviderListResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/sso/providers`
	);
}

export function createSsoProvider(
	workspaceId: string,
	input: CreateSsoProviderInput
): Promise<ApiResult<SsoProvider>> {
	return apiClient.post<SsoProvider>(`/api/v1/workspaces/${enc(workspaceId)}/sso/providers`, input);
}

export function updateSsoProvider(
	workspaceId: string,
	providerId: string,
	input: UpdateSsoProviderInput
): Promise<ApiResult<SsoProvider>> {
	return apiClient.patch<SsoProvider>(
		`/api/v1/workspaces/${enc(workspaceId)}/sso/providers/${enc(providerId)}`,
		input
	);
}

export function deleteSsoProvider(
	workspaceId: string,
	providerId: string
): Promise<ApiResult<DeleteEntityResponse>> {
	return apiClient.delete<DeleteEntityResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/sso/providers/${enc(providerId)}`
	);
}

export function deprovisionSsoUser(
	workspaceId: string,
	userId: string
): Promise<ApiResult<DeprovisionSsoUserResponse>> {
	return apiClient.post<DeprovisionSsoUserResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/sso/deprovision/${enc(userId)}`
	);
}

export function discoverWorkspaceSso(
	workspaceSlug: string
): Promise<ApiResult<DiscoverWorkspaceSsoResponse>> {
	return apiClient.get<DiscoverWorkspaceSsoResponse>(
		`/api/v1/sso/workspaces/${enc(workspaceSlug.trim())}/providers`
	);
}

export function startSsoLogin(
	providerId: string,
	input?: StartSsoLoginInput
): Promise<ApiResult<StartSsoLoginResponse>> {
	return apiClient.post<StartSsoLoginResponse>(`/api/v1/sso/${enc(providerId)}/start`, input ?? {});
}

export function completeSsoCallback(
	providerId: string,
	input: SsoCallbackInput
): Promise<ApiResult<SsoCallbackResponse>> {
	return apiClient.post<SsoCallbackResponse>(`/api/v1/sso/${enc(providerId)}/callback`, input);
}

// ---------------------------------------------------------------------------
// GDPR Export & Erasure
// ---------------------------------------------------------------------------

export function listGdprRequests(workspaceId: string): Promise<ApiResult<GdprRequestListResponse>> {
	return apiClient.get<GdprRequestListResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/gdpr/requests`
	);
}

export function requestGdprExport(
	workspaceId: string,
	input?: GdprActionInput
): Promise<ApiResult<GdprRequest>> {
	return apiClient.post<GdprRequest>(
		`/api/v1/workspaces/${enc(workspaceId)}/gdpr/export`,
		input ?? {}
	);
}

export function requestGdprErasure(
	workspaceId: string,
	input?: GdprActionInput
): Promise<ApiResult<GdprRequest>> {
	return apiClient.post<GdprRequest>(
		`/api/v1/workspaces/${enc(workspaceId)}/gdpr/erasure`,
		input ?? {}
	);
}
