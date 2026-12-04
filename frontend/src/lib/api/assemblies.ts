import { apiClient, type ApiResult } from './client';

const enc = encodeURIComponent;

export const ASSEMBLY_SCHEMA_V1 = 'sv.assembly.v1' as const;
export const MAX_ASSEMBLY_SPACES = 24;

export type AssemblyPaymentProvider = 'stripe' | 'adyen' | 'wechat' | 'alipay';

export interface AssemblySpaceSpec {
	parent_slug?: string | null;
	slug: string;
	name: string;
	node_kind: string;
	icon?: string;
	modules: string[];
}

export interface AssemblyFormSpec {
	space_slug: string;
	key: string;
	name: string;
	fields: Record<string, unknown>[];
	transitions?: Record<string, unknown>[];
}

export interface AssemblyLinkSpec {
	source_space_slug: string;
	target_space_slug: string;
	relation_type: string;
}

export interface AppAssemblyBlueprint {
	schema: typeof ASSEMBLY_SCHEMA_V1;
	title: string;
	summary: string;
	region_code: string;
	default_locale?: string | null;
	spaces: AssemblySpaceSpec[];
	forms: AssemblyFormSpec[];
	links: AssemblyLinkSpec[];
	payment_provider?: AssemblyPaymentProvider | null;
}

export interface AssemblyPublicExposure {
	has_public_sites: boolean;
	public_modules: string[];
	requested_payment_provider?: string | null;
}

export interface AssemblyPreflightReport {
	spaces_count: number;
	forms_count: number;
	mounts_count: number;
	links_count: number;
	public_exposure: AssemblyPublicExposure;
	warnings: string[];
	digest: string;
}

export type AssemblyDraftStatus = 'pending' | 'approved' | 'committed' | 'rejected' | string;

export interface AssemblyDraft {
	draft_id: string;
	workspace_id?: string;
	status: AssemblyDraftStatus;
	title: string;
	summary: string;
	author_kind?: string | null;
	author_id?: string | null;
	author_name?: string | null;
	note?: string | null;
	preflight: AssemblyPreflightReport;
	blueprint: AppAssemblyBlueprint;
	result?: CommitAssemblyResponse | null;
	created_at: string;
	reviewed_at?: string | null;
}

export interface AssemblyListResponse {
	assemblies: AssemblyDraft[];
}

export interface ProposeAssemblyRequest {
	blueprint: AppAssemblyBlueprint;
	note?: string;
}

export interface ProposeAssemblyResponse {
	draft_id: string;
	status: AssemblyDraftStatus;
	preflight: AssemblyPreflightReport;
	blueprint: AppAssemblyBlueprint;
}

export interface CommitAssemblyRequest {
	digest?: string;
	comment?: string;
}

export interface CommittedAssemblySpace {
	id: string;
	slug: string;
	name: string;
	node_kind: string;
	parent_id: string | null;
	depth: number;
}

export interface CommittedAssemblyForm {
	id: string;
	space_id: string;
	space_slug: string;
	key: string;
	name: string;
}

export interface CommittedAssemblyMount {
	id: string;
	space_id: string;
	module_kind: string;
}

export interface CommittedAssemblyLink {
	id: string;
	source_space_id: string;
	target_space_id: string;
	relation_type: string;
}

export interface CommitAssemblyResponse {
	draft_id: string;
	status: string;
	digest: string;
	spaces: CommittedAssemblySpace[];
	forms: CommittedAssemblyForm[];
	mounts: CommittedAssemblyMount[];
	links: CommittedAssemblyLink[];
}

export type BlueprintValidationReason =
	| 'invalid_json'
	| 'not_object'
	| 'invalid_schema'
	| 'title_required'
	| 'spaces_required'
	| 'too_many_spaces'
	| 'invalid_space_entry'
	| 'duplicate_space_slug';

export type ParseBlueprintResult =
	| { ok: true; blueprint: AppAssemblyBlueprint }
	| { ok: false; reason: BlueprintValidationReason; detail?: string };

export const SAMPLE_ASSEMBLY_BLUEPRINT: AppAssemblyBlueprint = {
	schema: ASSEMBLY_SCHEMA_V1,
	title: 'Cafe Storefront & Ops Hub',
	summary: 'Multi-space cafe storefront with menu catalog, customer orders, and HQ operations.',
	region_code: 'global',
	default_locale: 'en',
	spaces: [
		{
			slug: 'cafe-hq',
			name: 'Cafe HQ Operations',
			node_kind: 'space',
			icon: 'building',
			modules: ['forms', 'flow', 'board']
		},
		{
			parent_slug: 'cafe-hq',
			slug: 'downtown-store',
			name: 'Downtown Flagship Store',
			node_kind: 'store',
			icon: 'store',
			modules: ['forms', 'site', 'flow']
		}
	],
	forms: [
		{
			space_slug: 'cafe-hq',
			key: 'menu_items',
			name: 'Menu Catalog',
			fields: [
				{ key: 'title', label: 'Item Name', field_type: 'text', required: true },
				{ key: 'price_cents', label: 'Price (minor)', field_type: 'number', required: true }
			]
		},
		{
			space_slug: 'downtown-store',
			key: 'store_orders',
			name: 'Store Orders',
			fields: [
				{ key: 'customer_name', label: 'Customer', field_type: 'text', required: true },
				{ key: 'total_cents', label: 'Total (minor)', field_type: 'number', required: true }
			]
		}
	],
	links: [
		{
			source_space_slug: 'downtown-store',
			target_space_slug: 'cafe-hq',
			relation_type: 'references'
		}
	],
	payment_provider: 'stripe'
};

/**
 * Validates and normalizes user-supplied `sv.assembly.v1` JSON before calling `proposeAssembly`.
 */
export function parseAssemblyBlueprintJson(raw: string): ParseBlueprintResult {
	let parsed: unknown;
	try {
		parsed = JSON.parse(raw);
	} catch {
		return { ok: false, reason: 'invalid_json' };
	}
	if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
		return { ok: false, reason: 'not_object' };
	}
	const rec = parsed as Record<string, unknown>;
	if (rec.schema !== ASSEMBLY_SCHEMA_V1) {
		return { ok: false, reason: 'invalid_schema' };
	}
	const title = typeof rec.title === 'string' ? rec.title.trim() : '';
	if (!title) {
		return { ok: false, reason: 'title_required' };
	}
	if (!Array.isArray(rec.spaces) || rec.spaces.length === 0) {
		return { ok: false, reason: 'spaces_required' };
	}
	if (rec.spaces.length > MAX_ASSEMBLY_SPACES) {
		return { ok: false, reason: 'too_many_spaces' };
	}

	const slugs = new Set<string>();
	const spaces: AssemblySpaceSpec[] = [];
	for (const entry of rec.spaces) {
		if (!entry || typeof entry !== 'object' || Array.isArray(entry)) {
			return { ok: false, reason: 'invalid_space_entry' };
		}
		const item = entry as Record<string, unknown>;
		const slug = typeof item.slug === 'string' ? item.slug.trim() : '';
		const name = typeof item.name === 'string' ? item.name.trim() : '';
		if (!slug || !name) {
			return { ok: false, reason: 'invalid_space_entry' };
		}
		if (slugs.has(slug)) {
			return { ok: false, reason: 'duplicate_space_slug', detail: slug };
		}
		slugs.add(slug);
		spaces.push({
			...(typeof item.parent_slug === 'string' && item.parent_slug.trim()
				? { parent_slug: item.parent_slug.trim() }
				: {}),
			slug,
			name,
			node_kind:
				typeof item.node_kind === 'string' && item.node_kind.trim() ? item.node_kind : 'space',
			...(typeof item.icon === 'string' && item.icon.trim() ? { icon: item.icon.trim() } : {}),
			modules: Array.isArray(item.modules)
				? item.modules.filter((m): m is string => typeof m === 'string' && m.trim().length > 0)
				: []
		});
	}

	const forms: AssemblyFormSpec[] = Array.isArray(rec.forms)
		? rec.forms
				.filter((f): f is Record<string, unknown> =>
					Boolean(f && typeof f === 'object' && !Array.isArray(f))
				)
				.map((f) => ({
					space_slug: typeof f.space_slug === 'string' ? f.space_slug : '',
					key: typeof f.key === 'string' ? f.key : '',
					name: typeof f.name === 'string' ? f.name : '',
					fields: Array.isArray(f.fields)
						? f.fields.filter((field): field is Record<string, unknown> =>
								Boolean(field && typeof field === 'object' && !Array.isArray(field))
							)
						: [],
					...(Array.isArray(f.transitions)
						? {
								transitions: f.transitions.filter((tr): tr is Record<string, unknown> =>
									Boolean(tr && typeof tr === 'object' && !Array.isArray(tr))
								)
							}
						: {})
				}))
		: [];

	const links: AssemblyLinkSpec[] = Array.isArray(rec.links)
		? rec.links
				.filter((l): l is Record<string, unknown> =>
					Boolean(l && typeof l === 'object' && !Array.isArray(l))
				)
				.map((l) => ({
					source_space_slug: typeof l.source_space_slug === 'string' ? l.source_space_slug : '',
					target_space_slug: typeof l.target_space_slug === 'string' ? l.target_space_slug : '',
					relation_type: typeof l.relation_type === 'string' ? l.relation_type : 'references'
				}))
		: [];

	const rawProvider =
		typeof rec.payment_provider === 'string' ? rec.payment_provider.trim().toLowerCase() : null;
	const paymentProvider: AssemblyPaymentProvider | null =
		rawProvider === 'stripe' ||
		rawProvider === 'adyen' ||
		rawProvider === 'wechat' ||
		rawProvider === 'alipay'
			? rawProvider
			: null;

	return {
		ok: true,
		blueprint: {
			schema: ASSEMBLY_SCHEMA_V1,
			title,
			summary: typeof rec.summary === 'string' ? rec.summary.trim() : '',
			region_code:
				typeof rec.region_code === 'string' && rec.region_code.trim()
					? rec.region_code.trim().toLowerCase()
					: 'global',
			default_locale:
				typeof rec.default_locale === 'string' && rec.default_locale.trim()
					? rec.default_locale.trim()
					: null,
			spaces,
			forms,
			links,
			payment_provider: paymentProvider
		}
	};
}

export interface AssemblyPreflightSummaryView {
	spacesCount: number;
	formsCount: number;
	mountsCount: number;
	linksCount: number;
	hasPublicExposure: boolean;
	publicModules: string[];
	requestedPaymentProvider: string | null;
	warningCount: number;
	warnings: string[];
	shortDigest: string;
	isPending: boolean;
	isCommitted: boolean;
}

/**
 * Derives UI-ready preflight counters, exposure flags, and short digest from an `AssemblyDraft`.
 */
export function buildAssemblyPreflightView(draft: AssemblyDraft): AssemblyPreflightSummaryView {
	const pf = draft.preflight;
	const exposure = pf.public_exposure ?? {
		has_public_sites: false,
		public_modules: [],
		requested_payment_provider: null
	};
	const publicModules = exposure.public_modules ?? [];
	const requestedPaymentProvider =
		exposure.requested_payment_provider ?? draft.blueprint?.payment_provider ?? null;
	const warnings = pf.warnings ?? [];
	const digest = pf.digest ?? '';

	return {
		spacesCount: pf.spaces_count ?? draft.blueprint?.spaces?.length ?? 0,
		formsCount: pf.forms_count ?? draft.blueprint?.forms?.length ?? 0,
		mountsCount: pf.mounts_count ?? 0,
		linksCount: pf.links_count ?? draft.blueprint?.links?.length ?? 0,
		hasPublicExposure:
			Boolean(exposure.has_public_sites) ||
			publicModules.length > 0 ||
			Boolean(requestedPaymentProvider),
		publicModules,
		requestedPaymentProvider,
		warningCount: warnings.length,
		warnings,
		shortDigest: digest.length > 12 ? digest.slice(0, 12) : digest,
		isPending: draft.status === 'pending' || draft.status === 'approved',
		isCommitted: draft.status === 'committed'
	};
}

// ---------------------------------------------------------------------------
// REST endpoints (Stage 3 App Assembly)
// ---------------------------------------------------------------------------

export function listAssemblies(
	workspaceId: string,
	status?: 'pending' | 'approved' | 'committed' | 'rejected' | 'all'
): Promise<ApiResult<AssemblyListResponse>> {
	const qs = status ? `?status=${enc(status)}` : '';
	return apiClient.get<AssemblyListResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/assemblies${qs}`
	);
}

export function proposeAssembly(
	workspaceId: string,
	body: ProposeAssemblyRequest
): Promise<ApiResult<ProposeAssemblyResponse>> {
	return apiClient.post<ProposeAssemblyResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/assemblies/propose`,
		body
	);
}

export function commitAssembly(
	workspaceId: string,
	draftId: string,
	body: CommitAssemblyRequest = {}
): Promise<ApiResult<CommitAssemblyResponse>> {
	return apiClient.post<CommitAssemblyResponse>(
		`/api/v1/workspaces/${enc(workspaceId)}/assemblies/${enc(draftId)}/commit`,
		body
	);
}

export const assembliesApi = {
	listAssemblies,
	proposeAssembly,
	commitAssembly
};
