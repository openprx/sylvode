/**
 * Client side of the `secret` field type (`apps/api/src/forms/secrets`): write-only values.
 *
 * A secret never appears in `values`. A record response carries a marker per readable secret
 * field (`FormRecord.secrets`); the clear value is only ever sent by a write (`SecretDraft`) or
 * returned by one explicit reveal call, and is never kept here: nothing in this module stores,
 * caches or logs a value.
 */

import {
	type FieldTypeSecretSwitches,
	type FormField,
	type FormPermissions,
	type FormRecord,
	type FormSecretMarker,
	formsApi
} from '#lib/api/forms.js';

/** Hard cap the server applies to a secret value, in UTF-8 bytes. */
export const SECRET_MAX_BYTES = 4096;
/** Seconds a revealed value stays on screen. */
export const SECRET_REVEAL_SECONDS = 30;

export function isSecretField(field: Pick<FormField, 'type'>): boolean {
	return field.type === 'secret';
}

/** The draft of a secret field: nothing typed (`''`), a new value (string) or an explicit clear. */
export interface SecretClearDraft {
	secret: 'clear';
}

export const SECRET_CLEAR_DRAFT: SecretClearDraft = Object.freeze({ secret: 'clear' as const });

export function isSecretClearDraft(draft: unknown): draft is SecretClearDraft {
	return (
		typeof draft === 'object' &&
		draft !== null &&
		(draft as { secret?: unknown }).secret === 'clear'
	);
}

/** Roles whose reveal grant the permissions editor sets. */
export type SecretRevealRole = 'owner' | 'admin' | 'member';
export const SECRET_REVEAL_ROLES: readonly SecretRevealRole[] = ['owner', 'admin', 'member'];

export type SecretState = 'set' | 'unset' | 'unavailable';

/** What a marker says; a missing marker (no read access, or not loaded) reads as not set. */
export function secretState(marker: FormSecretMarker | null | undefined): SecretState {
	if (!marker || !marker.set) return 'unset';
	return marker.unavailable ? 'unavailable' : 'set';
}

/**
 * What a display reads for a field: the stored value, or the marker for a secret (its value is
 * never in `values`).
 */
export function recordFieldValue(
	record: Pick<FormRecord, 'values' | 'secrets'> | null | undefined,
	field: Pick<FormField, 'key' | 'type'>
): unknown {
	if (!record) return undefined;
	if (isSecretField(field)) return record.secrets?.[field.key];
	return record.values?.[field.key];
}

export function isSecretMarker(value: unknown): value is FormSecretMarker {
	return (
		typeof value === 'object' &&
		value !== null &&
		typeof (value as FormSecretMarker).set === 'boolean'
	);
}

/** Whether the effective permission grants `reveal` on a field (default deny, even for owners). */
export function fieldRevealAllowed(
	permissions: Pick<FormPermissions, 'effective'> | null | undefined,
	fieldKey: string
): boolean {
	const effective = permissions?.effective;
	if (!effective || effective.is_bot) return false;
	return effective.fields[fieldKey]?.reveal === true;
}

const OFF: FieldTypeSecretSwitches = { configured: false, plain_http_allowed: false };
let switches: Promise<FieldTypeSecretSwitches> | null = null;

/** The server's secret switches (`GET /field-types`), asked once per page load; failure reads as off. */
export function loadSecretSwitches(): Promise<FieldTypeSecretSwitches> {
	switches ??= formsApi
		.getFieldTypes()
		.then((response) => (response.code === 0 && response.data?.secret) || OFF)
		.catch(() => OFF)
		.then((result) => {
			if (result === OFF) switches = null;
			return result;
		});
	return switches;
}

export type RevealBlock = 'not_configured' | 'insecure_transport';

/** Why the reveal button is disabled, or `null` when it may be used. */
export function revealBlock(
	config: FieldTypeSecretSwitches,
	secureContext: boolean
): RevealBlock | null {
	if (!config.configured) return 'not_configured';
	if (!secureContext && !config.plain_http_allowed) return 'insecure_transport';
	return null;
}

/** Whether this page was loaded over a secure context (HTTPS or localhost). */
export function pageIsSecureContext(): boolean {
	return typeof window === 'undefined' ? true : window.isSecureContext;
}

/** Seconds a reveal answered 429 asks to wait (`Retry-After`, read by the API client). */
export function retryAfterSeconds(details: unknown): number {
	const value = (details as { retry_after_secs?: unknown } | null | undefined)?.retry_after_secs;
	return typeof value === 'number' && Number.isFinite(value) && value > 0 ? Math.ceil(value) : 5;
}

export interface SecretChange {
	key: string;
	op: 'set' | 'replaced' | 'cleared' | 'unknown';
}

/** The `secret_changes` of a record event payload (keys and operations only, never values). */
export function secretChangesOf(payload: unknown): SecretChange[] {
	const raw = (payload as { secret_changes?: unknown } | null | undefined)?.secret_changes;
	if (!Array.isArray(raw)) return [];
	const changes: SecretChange[] = [];
	for (const item of raw) {
		const key = (item as { key?: unknown } | null)?.key;
		const op = (item as { op?: unknown } | null)?.op;
		if (typeof key !== 'string') continue;
		changes.push({
			key,
			op: op === 'set' || op === 'replaced' || op === 'cleared' ? op : 'unknown'
		});
	}
	return changes;
}
