/** Pure helpers of the drafts list and the review dialog. */
import type {
	ChangeEntry,
	ChangeOp,
	ChangesBase,
	ChangeWhere,
	Draft,
	DraftChanges,
	DraftStatus,
	DraftSummary,
	ValidationIssue
} from './wire';

export type Tone = 'neutral' | 'success' | 'warning' | 'danger';

export const STATUS_FILTERS: readonly DraftStatus[] = [
	'pending',
	'approved',
	'rejected',
	'failed',
	'expired',
	'cancelled'
];

export function statusTone(status: DraftStatus): Tone {
	switch (status) {
		case 'approved':
			return 'success';
		case 'pending':
			return 'warning';
		case 'failed':
			return 'danger';
		default:
			return 'neutral';
	}
}

export function riskTone(risk: string): Tone {
	switch (risk) {
		case 'read':
			return 'neutral';
		case 'write':
			return 'warning';
		default:
			return 'danger';
	}
}

export type Words = (key: string, values?: Record<string, string>) => string;

/**
 * One line that says what a draft is about: a form's key or id, the slot and the scope, or the
 * page of a site. A site page draft without a page is a title change (update) or a new page.
 */
export function targetLine(draft: Pick<DraftSummary, 'kind' | 'target'>, words: Words): string {
	const target = draft.target;
	const text = (key: string): string => {
		const value = target[key];
		return typeof value === 'string' ? value : '';
	};
	if (draft.kind === 'form_schema') {
		return text('form_id')
			? words('drafts.target.form')
			: words('drafts.target.newForm', { name: text('name') || text('key') });
	}
	if (draft.kind === 'layout') {
		return words('drafts.target.layout', {
			slot: text('slot_id'),
			scope: words(`drafts.target.scope_${text('scope_kind')}`)
		});
	}
	if (draft.kind === 'package_upload') return `${text('package_key')}@${text('version')}`;
	if (draft.kind === 'bot_write')
		return words('drafts.target.botWrite', { operation: text('operation') });
	if (draft.kind === 'site_page') {
		const op = text('op');
		const base = draft.target.base_page;
		const route =
			typeof base === 'object' &&
			base !== null &&
			typeof (base as { route?: unknown }).route === 'string'
				? (base as { route: string }).route
				: '';
		if (text('page_id') === '' && op === 'update') return words('drafts.target.siteTitle');
		if (op === 'create') return words('drafts.target.pageCreate');
		return words(`drafts.target.page_${op}`, { route });
	}
	return draft.kind;
}

/** What a reviewer reads first in a held bot write: the request exactly as the bot sent it. */
export interface HeldWriteFacts {
	method: string;
	path: string;
	query: string | null;
	body: string | null;
	idempotencyKey: string | null;
}

/** Reads the `spec` of a `bot_write` draft; null when it is not shaped like one. */
export function heldWriteFacts(spec: unknown): HeldWriteFacts | null {
	if (typeof spec !== 'object' || spec === null) return null;
	const value = spec as Record<string, unknown>;
	if (typeof value.method !== 'string' || typeof value.path !== 'string') return null;
	const text = (key: string): string | null => {
		const found = value[key];
		return typeof found === 'string' && found !== '' ? found : null;
	};
	return {
		method: value.method,
		path: value.path,
		query: text('query'),
		body:
			value.body === null || value.body === undefined ? null : JSON.stringify(value.body, null, 2),
		idempotencyKey: text('idempotency_key')
	};
}

/** What came back from replaying an approved held write: the status the bot would have seen. */
export function replayStatus(result: Draft['result']): number | null {
	const status = result?.status;
	return typeof status === 'number' ? status : null;
}

export interface HeldBodyEntry {
	key: string;
	label: string;
	value: string;
	redacted: boolean;
}

const SECRET_KEY_RE = /(password|secret|token|api_?key|private_?key|credential)/i;

function humanizeFieldKey(key: string): string {
	const spaced = key
		.replace(/([a-z0-9])([A-Z])/g, '$1 $2')
		.replace(/[_-]+/g, ' ')
		.trim();
	if (!spaced) return key;
	return spaced.charAt(0).toUpperCase() + spaced.slice(1);
}

function formatHeldValue(value: unknown): string {
	if (value === null || value === undefined) return '—';
	if (typeof value === 'string') return value === '' ? '—' : value;
	if (typeof value === 'number' || typeof value === 'boolean') return String(value);
	if (Array.isArray(value)) {
		if (value.length === 0) return '[]';
		const allPrimitive = value.every(
			(item) => typeof item === 'string' || typeof item === 'number' || typeof item === 'boolean'
		);
		if (allPrimitive) {
			const shown = value.slice(0, 6).map(String).join(', ');
			return value.length > 6 ? `${shown} (+${value.length - 6})` : shown;
		}
		return JSON.stringify(value);
	}
	return JSON.stringify(value);
}

/**
 * Parses a held bot write's JSON body into human-readable top-level key/value entries.
 * Returns null if the body is empty, invalid JSON, or not a plain JSON object.
 */
export function heldBodyEntries(body: string | null): HeldBodyEntry[] | null {
	if (!body) return null;
	try {
		const parsed: unknown = JSON.parse(body);
		if (typeof parsed !== 'object' || parsed === null || Array.isArray(parsed)) return null;
		const entries = Object.entries(parsed as Record<string, unknown>);
		if (entries.length === 0) return null;
		return entries.map(([key, raw]) => {
			const redacted = SECRET_KEY_RE.test(key) || raw === '[REDACTED]';
			return {
				key,
				label: humanizeFieldKey(key),
				value: redacted ? '' : formatHeldValue(raw),
				redacted
			};
		});
	} catch {
		return null;
	}
}

export function httpMethodTone(method: string): Tone {
	switch (method.toUpperCase()) {
		case 'DELETE':
			return 'danger';
		case 'POST':
			return 'success';
		case 'PUT':
		case 'PATCH':
			return 'warning';
		default:
			return 'neutral';
	}
}

/** What a reviewer checks first in a package upload draft: the package and who signed it. */
export interface UploadFacts {
	packageKey: string;
	version: string;
	kind: string;
	sizeBytes: number;
	fileCount: number;
	publisher: string;
	signerKeyId: string;
	customCode: boolean;
}

/** Reads the `spec` of a package upload draft; null when it is not shaped like one. */
export function uploadFacts(spec: unknown): UploadFacts | null {
	if (typeof spec !== 'object' || spec === null) return null;
	const value = spec as Record<string, unknown>;
	const publisher = value.publisher as { id?: unknown; key_id?: unknown } | null | undefined;
	if (typeof value.package_key !== 'string' || typeof value.version !== 'string') return null;
	return {
		packageKey: value.package_key,
		version: value.version,
		kind: typeof value.kind === 'string' ? value.kind : '',
		sizeBytes: typeof value.size_bytes === 'number' ? value.size_bytes : 0,
		fileCount: typeof value.file_count === 'number' ? value.file_count : 0,
		publisher: typeof publisher?.id === 'string' ? publisher.id : '',
		signerKeyId: typeof publisher?.key_id === 'string' ? publisher.key_id : '',
		customCode: value.custom_code === true
	};
}

/** What a draft holds, as counts a reviewer reads before the full spec. */
export interface ChangeSummary {
	/** What the proposed content holds; null for kinds that have no countable parts. */
	content: { kind: 'fields' | 'nodes'; count: number } | null;
	capabilities: { total: number; added: number };
	/** Pages of published sites that would show it. */
	publicCount: number;
	errors: number;
	warnings: number;
}

function countNodes(node: unknown): number {
	if (typeof node !== 'object' || node === null) return 0;
	const children = (node as { children?: unknown }).children;
	return (
		1 + (Array.isArray(children) ? children.reduce((sum, child) => sum + countNodes(child), 0) : 0)
	);
}

/**
 * Counts for the review's first look. The API sends only the proposed spec, not the one it
 * replaces, so these describe what is proposed and what it asks for, not a before and after.
 */
export function changeSummary(
	draft: Pick<Draft, 'kind' | 'spec' | 'capability_diff' | 'public' | 'validation'>
): ChangeSummary {
	const spec =
		typeof draft.spec === 'object' && draft.spec !== null
			? (draft.spec as Record<string, unknown>)
			: {};
	let content: ChangeSummary['content'] = null;
	if (draft.kind === 'form_schema' && Array.isArray(spec.fields))
		content = { kind: 'fields', count: spec.fields.length };
	else if (draft.kind === 'layout' && spec.root)
		content = { kind: 'nodes', count: countNodes(spec.root) };
	return {
		content,
		capabilities: {
			total: draft.capability_diff.length,
			added: draft.capability_diff.filter((item) => item.new).length
		},
		publicCount: draft.public.length,
		errors: draft.validation.errors.length,
		warnings: (draft.validation.warnings ?? []).length
	};
}

/** A byte count as KiB or MiB for the review line. */
export function formatBytes(bytes: number): string {
	if (bytes >= 1024 * 1024) return `${(bytes / (1024 * 1024)).toFixed(1)} MiB`;
	if (bytes >= 1024) return `${(bytes / 1024).toFixed(1)} KiB`;
	return `${bytes} B`;
}

/** Whether the viewer can approve: a person who administers the workspace, on a valid pending draft. */
export function canApprove(
	draft: Pick<DraftSummary, 'status' | 'valid'>,
	isAdmin: boolean
): boolean {
	return isAdmin && draft.status === 'pending' && draft.valid;
}

export function issueLine(issue: ValidationIssue): string {
	const where = issue.path && issue.path !== '' ? issue.path : '/';
	return issue.message ? `${where}  ${issue.code}: ${issue.message}` : `${where}  ${issue.code}`;
}

/** The new digest a `draft_stale` refusal carries, so the dialog can reload the state it names. */
export function staleDigest(details: unknown): string | null {
	if (typeof details !== 'object' || details === null) return null;
	const digest = (details as { review_digest?: unknown }).review_digest;
	return typeof digest === 'string' ? digest : null;
}

export function opTone(op: ChangeOp): Tone {
	switch (op) {
		case 'added':
			return 'success';
		case 'removed':
			return 'danger';
		default:
			return 'warning';
	}
}

/** A label that is a string or a language map, in the viewer's language, else any language there is. */
export function pickName(name: ChangeWhere['name'], lang: string | null | undefined): string {
	if (typeof name === 'string') return name;
	if (typeof name !== 'object' || name === null) return '';
	const base = (lang ?? 'en').split('-')[0];
	const values = name as Record<string, unknown>;
	for (const key of [lang ?? '', base, 'en', 'zh']) {
		const value = values[key];
		if (typeof value === 'string' && value !== '') return value;
	}
	const first = Object.values(values).find((value) => typeof value === 'string' && value !== '');
	return typeof first === 'string' ? first : '';
}

/** One path segment as `Field Name`, using the vocabulary's word for the kind when it has one. */
export function whereText(
	item: ChangeWhere,
	lang: string | null | undefined,
	kindWord: (kind: string) => string
): string {
	const name = pickName(item.name, lang);
	return name === '' ? kindWord(item.kind) : `${kindWord(item.kind)} ${name}`;
}

export interface ChangeGroup {
	/** The first segment all rows share (a field, a node, a page); null for a change to the document itself. */
	head: ChangeWhere | null;
	rows: { entry: ChangeEntry; rest: ChangeWhere[] }[];
}

/** Entries grouped by their first path segment, in the order the server lists them. */
export function groupEntries(entries: readonly ChangeEntry[]): ChangeGroup[] {
	const groups: ChangeGroup[] = [];
	const keys: string[] = [];
	for (const entry of entries) {
		const head = entry.where[0] ?? null;
		const key = head ? `${head.kind}\u0000${JSON.stringify(head.name)}` : '';
		let at = keys.lastIndexOf(key);
		if (at < 0 || at !== groups.length - 1) {
			groups.push({ head, rows: [] });
			keys.push(key);
			at = groups.length - 1;
		}
		groups[at].rows.push({ entry, rest: entry.where.slice(1) });
	}
	return groups;
}

/** A value for one table cell: text as written, everything else as compact JSON. */
export function formatValue(value: unknown): string {
	if (typeof value === 'string') return value === '' ? '""' : value;
	if (value === undefined) return '';
	return JSON.stringify(value) ?? '';
}

export type BaseNotice =
	| { key: 'moved'; values: { version: string; current: string } }
	| { key: 'movedTarget'; values: Record<string, never> }
	| { key: 'missingLive' | 'missingNothing'; values: Record<string, never> }
	| { key: 'comparedVersion'; values: { version: string } }
	| { key: 'comparedLabel'; values: { label: string } }
	| { key: 'comparedLive' | 'nothing'; values: Record<string, never> };

/** What the reviewer must know about the state the diff was taken against. */
export function baseNotice(base: ChangesBase): BaseNotice {
	switch (base.state) {
		case 'moved':
			return base.version !== undefined && base.current_version !== undefined
				? {
						key: 'moved',
						values: { version: String(base.version), current: String(base.current_version) }
					}
				: { key: 'movedTarget', values: {} };
		case 'missing':
			return { key: base.compared_with === 'live' ? 'missingLive' : 'missingNothing', values: {} };
		case 'none':
			return { key: 'nothing', values: {} };
		default:
			if (base.label) return { key: 'comparedLabel', values: { label: base.label } };
			if (base.version !== undefined)
				return { key: 'comparedVersion', values: { version: String(base.version) } };
			return { key: 'comparedLive', values: {} };
	}
}

/** Approval is refused by the server when the base moved or is gone, so the dialog says so up front. */
export function baseBlocksApproval(changes: Pick<DraftChanges, 'base'> | null): boolean {
	return changes !== null && (changes.base.state === 'moved' || changes.base.state === 'missing');
}
