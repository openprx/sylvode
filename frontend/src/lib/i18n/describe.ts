import { get } from 'svelte/store';
// The relative path is the stand-in the app aliases `svelte-i18n` to (`vite.config.ts`): the same
// store in the app, and importable by the unit tests, where the package itself is not resolvable.
import { locale, t } from './svelte-i18n';

type Translate = (key: string, options?: { values?: Record<string, string | number> }) => string;

interface Describable {
	message?: string;
	messageKey?: string;
	messageValues?: Record<string, string | number>;
	error_code?: string;
}

/**
 * Stable Sylvode API `error_code` values that map to localized copy under `errors.api.<code>`.
 */
export const API_ERROR_CODES: ReadonlySet<string> = new Set([
	'unauthorized',
	'unauthenticated',
	'forbidden',
	'not_found',
	'conflict',
	'validation_error',
	'bad_request',
	'rate_limited',
	'too_many_requests',
	'internal_error',
	'invalid_credentials',
	'account_disabled',
	'slug_exists',
	'email_exists',
	'installation_exists',
	'installation_approver_lost',
	'key_revoked',
	'index_revoked',
	'quota_exceeded',
	'feature_disabled',
	'payload_too_large',
	'dependency_exists',
	'invalid_transition',
	'already_exists',
	'policy_rejected',
	'limit_exceeded',
	'stale_frontier',
	'invalid_update',
	'resync_required',
	'authorization_churn',
	'server_rejected',
	'server_draining',
	'checksum_mismatch',
	'unsupported_format',
	'unsupported_protocol',
	'request_aborted',
	'mount_target_linked',
	'space_resources_linked',
	'mount_already_exists',
	'space_slug_conflict',
	'space_move_cycle',
	'space_depth_exceeded',
	'space_parent_archived',
	'system_root_immutable',
	'system_root_protected',
	'link_already_exists',
	'link_self_reference',
	'link_entity_id_invalid',
	'link_relation_type_invalid',
	'link_entity_kind_invalid',
	'link_space_mismatch',
	'space_node_kind_invalid',
	'space_node_kind_reserved',
	'mount_module_kind_invalid',
	'mount_mode_invalid',
	'space_preset_invalid',
	'space_name_invalid',
	'space_slug_invalid',
	'space_slug_reserved',
	'space_icon_invalid',
	'space_region_invalid',
	'space_locale_invalid',
	'json_object_required'
]);

const CJK_RE = /[\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff]/;

function isChineseLocale(lang: string): boolean {
	return lang.toLowerCase().startsWith('zh');
}

function isRawEnglish(text: string): boolean {
	return !CJK_RE.test(text);
}

/**
 * The words for a failed result. A failure the client produced itself carries a `messageKey`
 * (`transport.*`) and no text, so the modules that make it never need an initialised locale;
 * the toast or state block that shows it calls this. Known `error_code` values resolve through
 * `errors.api.<code>`. When the active locale is Chinese and the server sent raw English prose
 * with no CJK characters, a localized Chinese `fallback` is preferred instead of leaking English.
 * `translate` defaults to the app locale and is replaced in tests.
 */
export function describeResult(
	result: Describable,
	fallback = '',
	translate: Translate = (key, options) => get(t)(key, options)
): string {
	if (result.messageKey) {
		return translate(result.messageKey, { values: result.messageValues });
	}

	if (result.error_code) {
		const code = result.error_code.trim().toLowerCase();
		if (API_ERROR_CODES.has(code)) {
			const key = `errors.api.${code}`;
			const localized = translate(key);
			if (localized && localized !== key) {
				return localized;
			}
		}
	}

	const message = result.message?.trim() ?? '';
	const cleanFallback = fallback.trim();

	if (
		message &&
		cleanFallback &&
		isChineseLocale(get(locale)) &&
		isRawEnglish(message) &&
		CJK_RE.test(cleanFallback)
	) {
		return cleanFallback;
	}

	return result.message || fallback;
}
