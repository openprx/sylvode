/**
 * Plain-language scenario metadata, console slot location descriptions, friendly package titles,
 * site-binding exposure summaries, upload/key validation, and in-place upgrade detection.
 */

import {
	MAX_PACKAGE_UPLOAD_BYTES,
	type Installation,
	type PackageDetail,
	type PackageSummary
} from './api';
import { normalizeLang, type Lang } from './capability-labels';
import { compareVersions } from './index-logic';
import { pickText } from './logic';

interface Bilingual {
	zh: string;
	en: string;
}

export interface SlotDescription {
	id: string;
	label: string;
	location: string;
}

const SLOT_META: Record<string, { label: Bilingual; location: Bilingual }> = {
	'form.record.detail': {
		label: { zh: '表单记录详情区', en: 'Record detail panel' },
		location: {
			zh: '打开任意表单记录详情页时展示在主内容区',
			en: 'Shown inside the main view when opening a form record'
		}
	},
	'form.record.actions': {
		label: { zh: '表单记录操作栏按钮', en: 'Record action buttons' },
		location: {
			zh: '显示在表单记录详情页顶部操作栏，点击可触发插件动作',
			en: 'Appears in the top action bar of a form record to trigger plugin actions'
		}
	},
	'project.home.widgets': {
		label: { zh: '项目首页看板组件', en: 'Project home widgets' },
		location: {
			zh: '嵌入在项目概览首页的数据卡片区域',
			en: 'Embedded as widgets on the project overview page'
		}
	},
	page: {
		label: { zh: '控制台独立页面', en: 'Dedicated console page' },
		location: {
			zh: '作为独立功能页挂载到导航菜单中打开',
			en: 'Opened as a full console page from the navigation menu'
		}
	}
};

/** Translates a console layout slot ID into a plain-language label and location explanation. */
export function describeSlot(slotId: string, locale: string | null | undefined): SlotDescription {
	const lang = normalizeLang(locale);
	const known = SLOT_META[slotId];
	if (known) {
		return {
			id: slotId,
			label: known.label[lang],
			location: known.location[lang]
		};
	}
	const readable = slotId
		.split('.')
		.map((part) => part.replace(/[_-]+/g, ' ').replace(/\b\w/g, (c) => c.toUpperCase()))
		.join(' · ');
	return {
		id: slotId,
		label: lang === 'zh' ? `自定义扩展插槽（${readable}）` : `Extension slot (${readable})`,
		location:
			lang === 'zh'
				? '安装后自动挂载到控制台对应的界面扩展区域'
				: 'Mounted into its corresponding console extension slot after installation'
	};
}

/** Curated localized display names for well-known built-in `sv/*` packages. */
const BUILTIN_TITLES: Record<string, Bilingual> = {
	'sv/commerce': { zh: '电商商城', en: 'Commerce' },
	'sv/code-delivery': { zh: '研发代码交付', en: 'Code Delivery' },
	'sv/customer-delivery': { zh: '客户交付跟踪', en: 'Customer Delivery' },
	'sv/equipment-maintenance': { zh: '设备维保管理', en: 'Equipment Maintenance' },
	'sv/service-request': { zh: '服务请求工单', en: 'Service Request' },
	'sv/service-desk': { zh: 'IT 服务台', en: 'Service Desk' },
	'sv/quality-corrective-action': { zh: '质量整改与 CAPA', en: 'Quality Corrective Action (CAPA)' },
	'sv/contract-review': { zh: '合同评审流程', en: 'Contract Review' },
	'sv/customer-feedback': { zh: '客户反馈收集', en: 'Customer Feedback' },
	'sv/incident-response': { zh: '故障应急响应', en: 'Incident Response' },
	'sv/it-service-desk': { zh: 'IT 服务台', en: 'IT Service Desk' },
	'sv/purchase-approval': { zh: '采购审批', en: 'Purchase Approval' },
	'sv/restaurant-ordering': { zh: '扫码点餐与门店运营', en: 'Restaurant Ordering' },
	'sv/help-center': { zh: '帮助中心与工单门户', en: 'Help Center Portal' },
	'sv/storefront': { zh: '在线商城门户', en: 'Online Storefront' }
};

/**
 * Turns a package's explicit title, built-in catalogue name, or raw `package_key` slug
 * (e.g. `sv/quality-corrective-action`) into a clean human-readable display title.
 */
export function friendlyPackageTitle(
	pkg: {
		package_key: string;
		title?: Record<string, string> | null;
		summary?: Record<string, string> | null;
	},
	locale: string | null | undefined
): string {
	const lang = normalizeLang(locale);
	const explicitTitle = pickText(pkg.title, locale ?? lang).trim();
	if (explicitTitle) return explicitTitle;

	const curated = BUILTIN_TITLES[pkg.package_key];
	if (curated) return curated[lang];

	// For private packages without an explicit title, prefer a crisp short localized summary in Chinese.
	if (lang === 'zh' && pkg.summary) {
		const rawZh = (pkg.summary.zh ?? pkg.summary['zh-CN'] ?? pkg.summary['zh-Hans'] ?? '').trim();
		if (rawZh && rawZh.length <= 18) return rawZh;
	}

	// Convert `<publisher>/<slug>` into Title Case words, stripping publisher namespace.
	const slug = pkg.package_key.includes('/')
		? pkg.package_key.split('/').slice(1).join(' ') || pkg.package_key
		: pkg.package_key;
	return slug
		.replace(/[-_]+/g, ' ')
		.trim()
		.replace(/\b\w/g, (ch) => ch.toUpperCase());
}

export interface ScenarioBadge {
	key: 'forms' | 'site' | 'layouts' | 'rules' | 'actions' | 'project' | 'wasm';
	label: string;
	tone: 'neutral' | 'success' | 'warning';
}

export interface ScenarioSource {
	kind?: string;
	custom_code?: boolean;
	formsCount?: number;
	layoutsCount?: number;
	pagesCount?: number;
	siteBindingsCount?: number;
	rulesCount?: number;
	actionsCount?: number;
	hasProjectBlock?: boolean;
}

/** Derives concise scenario capability badges from a package summary or detail analysis. */
export function scenarioBadges(
	source: ScenarioSource,
	locale: string | null | undefined
): ScenarioBadge[] {
	const lang: Lang = normalizeLang(locale);
	const out: ScenarioBadge[] = [];

	const add = (
		key: ScenarioBadge['key'],
		zh: string,
		en: string,
		tone: ScenarioBadge['tone'] = 'neutral'
	) => {
		if (!out.some((item) => item.key === key)) {
			out.push({ key, label: lang === 'zh' ? zh : en, tone });
		}
	};

	if ((source.formsCount ?? 0) > 0 || source.kind === 'form-template') {
		add('forms', '业务表单', 'Business forms');
	}
	if (
		(source.pagesCount ?? 0) > 0 ||
		(source.siteBindingsCount ?? 0) > 0 ||
		source.kind === 'page-template'
	) {
		add('site', '对外站点页面', 'Public site pages');
	}
	if ((source.layoutsCount ?? 0) > 0) {
		add('layouts', '控制台界面扩展', 'Console UI extensions');
	}
	if ((source.rulesCount ?? 0) > 0) {
		add('rules', '字段校验规则', 'Field validation rules');
	}
	if ((source.actionsCount ?? 0) > 0) {
		add('actions', '自定义动作', 'Custom actions');
	}
	if (source.hasProjectBlock) {
		add('project', '项目流程模板', 'Project workflow template');
	}
	if (source.custom_code) {
		add('wasm', '服务端扩展代码', 'Server-side code', 'warning');
	}

	return out;
}

/** Extracts a `ScenarioSource` from a loaded `PackageDetail`. */
export function scenarioSourceFromDetail(detail: PackageDetail): ScenarioSource {
	return {
		kind: detail.kind,
		custom_code: detail.custom_code,
		formsCount: detail.analysis.forms.length,
		layoutsCount: detail.analysis.layouts.length,
		pagesCount: detail.analysis.pages.length,
		siteBindingsCount:
			detail.analysis.site_bindings?.length ?? detail.manifest?.site_bindings?.length ?? 0,
		rulesCount: detail.analysis.rules.length,
		actionsCount: detail.analysis.actions.length,
		hasProjectBlock: Boolean(detail.manifest?.project)
	};
}

export interface SiteBindingDescription {
	bindingKey: string;
	bind: string;
	exposures: string[];
	hasVisitorAccess: boolean;
}

/** Summarizes what a site binding exposes to visitors and operators in plain language. */
export function describeSiteBinding(
	binding: { binding_key: string; bind: string; projection?: Record<string, unknown> },
	locale: string | null | undefined
): SiteBindingDescription {
	const lang = normalizeLang(locale);
	const exposures: string[] = [];
	let hasVisitorAccess = false;
	const proj = binding.projection;

	if (proj && typeof proj === 'object') {
		const visitor = proj.visitor as Record<string, unknown> | undefined;
		const operator = proj.operator as Record<string, unknown> | undefined;
		if (visitor && typeof visitor === 'object') {
			const caps: string[] = [];
			if (visitor.read || visitor.list || visitor.fields) {
				caps.push(lang === 'zh' ? '读取' : 'read');
			}
			if (visitor.submit || visitor.create) {
				caps.push(lang === 'zh' ? '提交表单' : 'submit');
			}
			if (visitor.update) {
				caps.push(lang === 'zh' ? '修改' : 'update');
			}
			if (caps.length > 0 || Object.keys(visitor).length > 0) {
				hasVisitorAccess = true;
				exposures.push(
					lang === 'zh'
						? `访客可${caps.length ? caps.join('、') : '访问'}`
						: `Visitors: ${caps.length ? caps.join(', ') : 'access'}`
				);
			}
		}
		if (operator && typeof operator === 'object' && Object.keys(operator).length > 0) {
			const caps: string[] = [];
			if (operator.read || operator.list || operator.fields) {
				caps.push(lang === 'zh' ? '查看' : 'read');
			}
			if (operator.submit || operator.create) {
				caps.push(lang === 'zh' ? '创建' : 'create');
			}
			if (operator.update || operator.transitions) {
				caps.push(lang === 'zh' ? '处理更新' : 'update');
			}
			exposures.push(
				lang === 'zh'
					? `操作员可${caps.length ? caps.join('、') : '管理'}`
					: `Operators: ${caps.length ? caps.join(', ') : 'manage'}`
			);
		}
	}

	if (exposures.length === 0) {
		exposures.push(
			lang === 'zh'
				? `将站点接口「${binding.binding_key}」映射到表单「${binding.bind}」`
				: `Maps site binding "${binding.binding_key}" to form "${binding.bind}"`
		);
	}

	return {
		bindingKey: binding.binding_key,
		bind: binding.bind,
		exposures,
		hasVisitorAccess
	};
}

export type UpgradeCandidate =
	| {
			source: 'workspace';
			version: string;
			digest: string;
			pkg: PackageSummary;
			pendingGeneration: number | null;
	  }
	| {
			source: 'public';
			version: string;
			origin: NonNullable<PackageSummary['origin']>;
			pendingGeneration: number | null;
	  };

/**
 * Detects whether an installation has a newer version available from EITHER:
 * (a) the workspace's own package store (uploaded/imported newer `.svpkg` with same `package_key`), or
 * (b) the public plugin index (`latestPublicVersion`).
 *
 * Picks the highest newer version across both sources. Returns `null` for revoked installations
 * or when no newer version exists.
 */
export function detectUpgradeCandidate(
	installation: Installation,
	workspacePackages: readonly PackageSummary[],
	latestPublicVersion: string | null
): UpgradeCandidate | null {
	if (installation.status === 'revoked') return null;

	const activeGen = installation.generations.find(
		(gen) => gen.generation === installation.active_generation
	);
	const pendingGen = installation.generations.find((gen) => gen.status === 'pending') ?? null;
	if (!activeGen) return null;

	const currentVersion = activeGen.package.version;
	const currentDigest = activeGen.package.digest;

	// (a) Best newer package already in the workspace package store.
	let bestLocal: PackageSummary | null = null;
	for (const pkg of workspacePackages) {
		if (pkg.package_key !== installation.package_key) continue;
		if (pkg.digest === currentDigest) continue;
		if (compareVersions(pkg.version, currentVersion) <= 0) continue;
		if (!bestLocal || compareVersions(pkg.version, bestLocal.version) > 0) {
			bestLocal = pkg;
		}
	}

	// (b) Public index newer version (if installation originated from an index).
	const currentPkg = workspacePackages.find((pkg) => pkg.digest === currentDigest);
	const origin = currentPkg?.origin ?? null;
	const hasPublicUpdate =
		origin !== null &&
		latestPublicVersion !== null &&
		compareVersions(latestPublicVersion, currentVersion) > 0;

	if (hasPublicUpdate && origin && latestPublicVersion) {
		// If a workspace package already holds this exact (or newer) version, prefer local directly!
		if (bestLocal && compareVersions(bestLocal.version, latestPublicVersion) >= 0) {
			return {
				source: 'workspace',
				version: bestLocal.version,
				digest: bestLocal.digest,
				pkg: bestLocal,
				pendingGeneration:
					pendingGen && pendingGen.package.digest === bestLocal.digest
						? pendingGen.generation
						: null
			};
		}
		return {
			source: 'public',
			version: latestPublicVersion,
			origin,
			pendingGeneration:
				pendingGen && pendingGen.package.version === latestPublicVersion
					? pendingGen.generation
					: null
		};
	}

	if (bestLocal) {
		return {
			source: 'workspace',
			version: bestLocal.version,
			digest: bestLocal.digest,
			pkg: bestLocal,
			pendingGeneration:
				pendingGen && pendingGen.package.digest === bestLocal.digest ? pendingGen.generation : null
		};
	}

	return null;
}

/**
 * Returns the live (non-revoked) installations whose active or pending generation currently uses
 * the given package digest. Matches backend `delete_package` refusal condition.
 */
export function liveInstallationsUsingDigest(
	digest: string,
	installations: readonly Installation[]
): Installation[] {
	return installations.filter((inst) => {
		if (inst.status === 'revoked') return false;
		return inst.generations.some(
			(gen) =>
				gen.package.digest === digest &&
				(gen.status === 'pending' ||
					(gen.status === 'approved' && gen.generation === inst.active_generation))
		);
	});
}

export type UploadFileValidationError = 'invalid_extension' | 'empty_file' | 'too_large' | null;

/** Validates a `.svpkg` file before uploading to the server. */
export function validateUploadFile(file: {
	name: string;
	size: number;
}): UploadFileValidationError {
	if (!file.name.toLowerCase().endsWith('.svpkg')) return 'invalid_extension';
	if (file.size <= 0) return 'empty_file';
	if (file.size > MAX_PACKAGE_UPLOAD_BYTES) return 'too_large';
	return null;
}

export type PublisherKeyValidationError =
	| 'publisher_empty'
	| 'publisher_reserved'
	| 'publisher_invalid'
	| 'public_key_empty'
	| 'public_key_invalid'
	| null;

const PUBLISHER_RE = /^[a-z0-9][a-z0-9-]{0,38}$/;
/** 32 bytes encoded as base64url without padding is always 43 characters. */
const BASE64URL_32_RE = /^[A-Za-z0-9_-]{43}$/;

/** Validates publisher ID and Ed25519 base64url public key matching backend rules. */
export function validatePublisherKeyInput(
	publisher: string,
	publicKey: string
): PublisherKeyValidationError {
	const p = publisher.trim();
	const k = publicKey.trim();
	if (!p) return 'publisher_empty';
	if (p === 'sv') return 'publisher_reserved';
	if (!PUBLISHER_RE.test(p)) return 'publisher_invalid';
	if (!k) return 'public_key_empty';
	if (!BASE64URL_32_RE.test(k)) return 'public_key_invalid';
	return null;
}
