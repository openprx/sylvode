/** The draft API of `apps/api/src/drafts` (contract C3, section 7). */

export type DraftKind =
	| 'form_schema'
	| 'layout'
	| 'package_install'
	| 'site_page'
	| 'package_upload'
	| 'bot_write';
export type DraftStatus =
	| 'pending'
	| 'approved'
	| 'rejected'
	| 'superseded'
	| 'failed'
	| 'expired'
	| 'cancelled';

export interface DraftAuthor {
	kind: string;
	id: string;
	name: string | null;
}

/** The plugin call that wrote a draft; the author is then the person who invoked the plugin. */
export interface DraftSource {
	installation_id: string;
	generation: number;
	package_key: string;
}

export interface DraftSummary {
	id: string;
	kind: DraftKind;
	/** Null for a package upload, which belongs to the workspace. */
	project_id: string | null;
	target: Record<string, unknown>;
	author: DraftAuthor;
	status: DraftStatus;
	valid: boolean;
	created_at: string;
	/** When a pending draft stops being approvable; only held bot writes expire. */
	expires_at?: string | null;
	/** Set when a plugin call wrote the draft. */
	source?: DraftSource | null;
}

export interface ValidationIssue {
	path?: string;
	code: string;
	message?: string;
}

export interface DraftValidation {
	valid: boolean;
	errors: ValidationIssue[];
	warnings?: ValidationIssue[];
}

export interface CapabilityDiffItem {
	capability: string;
	selector: Record<string, unknown>;
	risk: string;
	new: boolean;
	paths?: string[];
}

/** What the diff was taken against: the state the draft was written on, the live state, or nothing. */
export type ChangesBaseState = 'unchanged' | 'moved' | 'missing' | 'none';

export interface ChangesBase {
	state: ChangesBaseState;
	compared_with: 'base' | 'live' | 'nothing';
	/** Form schema version the draft was written on. */
	version?: number;
	/** Form schema version now. */
	current_version?: number;
	/** What the live side is called, e.g. the package version compared with. */
	label?: string;
	digest: string | null;
}

/** A label of one path segment: the name is a string or a map of language to text. */
export interface ChangeWhere {
	kind: 'field' | 'node' | 'prop' | 'page' | 'package' | string;
	name: string | Record<string, string>;
}

export type ChangeOp = 'added' | 'removed' | 'changed';

export interface ChangeEntry {
	/** JSON Pointer into the new document (the old one for removed values). */
	path: string;
	op: ChangeOp;
	where: ChangeWhere[];
	old?: unknown;
	new?: unknown;
	/** The value is secret: the server sent none. */
	redacted?: boolean;
	/** The value is a long string cut by the server. */
	clipped?: boolean;
}

/** Layout drafts only: where the layout would go. */
export interface ChangesContext {
	slot_id: string;
	enabled_in_slot: number;
	capacity: number | null;
}

export interface DraftChanges {
	base: ChangesBase;
	context?: ChangesContext;
	summary: { added: number; removed: number; changed: number };
	entries: ChangeEntry[];
	/** More entries exist than are listed; the summary counts stay complete. */
	truncated: boolean;
}

export interface Draft extends DraftSummary {
	/** Null for a kind with no diff (package install). */
	changes: DraftChanges | null;
	spec: unknown;
	note: string | null;
	validation: DraftValidation;
	capability_diff: CapabilityDiffItem[];
	/** Pages of published sites that would show the artefact; empty until sites exist. */
	public: Record<string, unknown>[];
	review_digest: string;
	review: { by: string | null; at: string | null; comment: string | null } | null;
	result: Record<string, unknown> | null;
}
