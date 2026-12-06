import { apiClient, authSessionChanged, type ApiResult } from './client';
import { createSingleApiCache } from './cache';
import { transportFailure } from './transport';

const AUTH_ME_TTL_MS = 30_000;
const AUTH_PREFS_TTL_MS = 60_000;

const meCache = createSingleApiCache<{ user: User }>(AUTH_ME_TTL_MS);
const preferencesCache = createSingleApiCache<PreferencesAnswer>(AUTH_PREFS_TTL_MS);

export function clearAuthApiCache(): void {
	meCache.clear();
	preferencesCache.clear();
}

export interface LoginRequest {
	email: string;
	password: string;
}

export interface User {
	id: string;
	email: string;
	name: string;
	role?: 'owner' | 'admin' | 'member';
	status?: 'active' | 'disabled';
	avatar_url?: string;
	created_at: string;
	updated_at?: string;
}

export interface RegisterRequest {
	email: string;
	password: string;
	name: string;
}

export interface LoginResponse {
	tokens: {
		access_token: string;
		refresh_token: string;
		token_type: string;
		access_expires_in: number;
		refresh_expires_in: number;
	};
	user: User;
}

export interface UpdateProfileRequest {
	name: string;
	email: string;
	avatar_url?: string | null;
}

export interface UpdatePasswordRequest {
	current_password: string;
	new_password: string;
}

/** The language of the e-mails the server sends; it follows the interface language. */
export type NotificationLanguage = 'en' | 'zh';

export interface NotificationPreferences {
	email_notification: boolean;
	mention_only: boolean;
	daily_digest: boolean;
	/** The server refuses a body without it: every save sends it. */
	language: NotificationLanguage;
}

export interface PreferencesAnswer {
	notification_prefs: NotificationPreferences & {
		plugin_sound?: { muted: boolean; volume: number };
	};
	/** False when the server has no e-mail delivery set up. */
	email_available: boolean;
}

export const authApi = {
	async login(credentials: LoginRequest): Promise<ApiResult<LoginResponse>> {
		const epoch = apiClient.beginAuthSession();
		const result = await apiClient.request<LoginResponse>(
			'POST',
			'/api/v1/auth/login',
			credentials,
			false
		);
		if (!apiClient.isAuthSessionEpoch(epoch))
			return apiClient.bindAuthResult(authSessionChanged<LoginResponse>(), epoch);
		if (result.code === 0 && result.data?.tokens?.access_token) {
			clearAuthApiCache();
			apiClient.installAuthSession(
				result.data.tokens.access_token,
				result.data.tokens.refresh_token ?? null,
				result.data.user.id
			);
		}
		return apiClient.bindAuthResult(result);
	},

	register(data: RegisterRequest): Promise<ApiResult<{ user: User }>> {
		return apiClient.post<{ user: User }>('/api/v1/auth/register', data);
	},

	/** Whether the instance has no account yet; answered without credentials. */
	setupStatus(): Promise<ApiResult<{ needs_setup: boolean }>> {
		return apiClient.get<{ needs_setup: boolean }>('/api/v1/auth/setup-status');
	},

	me(options?: { force?: boolean }): Promise<ApiResult<{ user: User }>> {
		return meCache.get(() => apiClient.get<{ user: User }>('/api/v1/auth/me'), options);
	},

	async updateProfile(data: UpdateProfileRequest): Promise<ApiResult<{ user: User }>> {
		const result = await apiClient.put<{ user: User }>('/api/v1/auth/me/profile', data);
		if (result.code === 0) meCache.clear();
		return result;
	},

	updatePassword(data: UpdatePasswordRequest): Promise<ApiResult<null>> {
		return apiClient.put<null>('/api/v1/auth/me/password', data);
	},

	getPreferences(options?: { force?: boolean }): Promise<ApiResult<PreferencesAnswer>> {
		return preferencesCache.get(
			() => apiClient.get<PreferencesAnswer>('/api/v1/auth/me/preferences'),
			options
		);
	},

	async updatePreferences(
		notification_prefs: NotificationPreferences
	): Promise<ApiResult<PreferencesAnswer>> {
		const result = await apiClient.put<PreferencesAnswer>('/api/v1/auth/me/preferences', {
			notification_prefs
		});
		if (result.code === 0) preferencesCache.clear();
		return result;
	},

	async logout(): Promise<ApiResult<null>> {
		clearAuthApiCache();
		if (typeof window !== 'undefined' && typeof BroadcastChannel !== 'undefined') {
			const channel = new BroadcastChannel('sv-session');
			channel.postMessage({ type: 'signout', user: apiClient.getAuthPrincipal() });
			channel.close();
		}
		const epoch = apiClient.beginAuthSession();
		const result = await apiClient.request<null>('POST', '/api/v1/auth/logout', undefined, false);
		if (!apiClient.isAuthSessionEpoch(epoch))
			return apiClient.bindAuthResult(authSessionChanged<null>(), epoch);
		apiClient.clearAuth();
		return apiClient.bindAuthResult(result);
	},
	async refreshToken(): Promise<ApiResult<{ token: string }>> {
		const epoch = apiClient.getAuthSessionEpoch();
		const refreshed = await apiClient.ensureFreshAccessToken(epoch);
		if (!apiClient.isAuthSessionEpoch(epoch)) return authSessionChanged();
		const token = apiClient.getToken();
		return refreshed && token
			? { code: 0, message: '', data: { token } }
			: transportFailure(401, 'transport.sessionRefreshFailed');
	}
};
