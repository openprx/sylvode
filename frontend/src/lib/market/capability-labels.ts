/**
 * Human-readable labels for every Sylvode capability ID (`<area>.<resource>.<verb>[/<subaction>]`)
 * and product area, in Chinese and English.
 *
 * Ensures no permission review, package detail, or grant table ever displays a raw cryptic slug
 * such as `governance.proposals.start_voting` to workspace administrators.
 */

export type Lang = 'zh' | 'en';

export function normalizeLang(locale: string | null | undefined): Lang {
	if (!locale) return 'zh';
	return locale.toLowerCase().startsWith('en') ? 'en' : 'zh';
}

interface Bilingual {
	zh: string;
	en: string;
}

interface AreaInfo {
	name: Bilingual;
	desc: Bilingual;
}

const AREAS: Record<string, AreaInfo> = {
	account: {
		name: { zh: '账号与偏好', en: 'Account' },
		desc: { zh: '当前用户的个人资料和偏好设置。', en: 'Your profile and personal preferences.' }
	},
	alerts: {
		name: { zh: '安全与告警', en: 'Alerts' },
		desc: {
			zh: '告警规则、接入告警及其分派处理。',
			en: 'Alert rules, incoming alerts, and routing.'
		}
	},
	catalogue: {
		name: { zh: '接口目录', en: 'API catalogue' },
		desc: { zh: '插件可调用的平台能力清单。', en: 'Platform operations available to plugins.' }
	},
	domains: {
		name: { zh: '业务域', en: 'Domains' },
		desc: { zh: '项目内的业务域划分与成员归属。', en: 'Project domains and domain membership.' }
	},
	drafts: {
		name: { zh: '待审草稿', en: 'Drafts' },
		desc: {
			zh: '等待人工审阅和确认的草稿内容。',
			en: 'Drafts waiting for human review and approval.'
		}
	},
	extensions: {
		name: { zh: '插件扩展', en: 'Extensions' },
		desc: {
			zh: '已安装的插件包、权限授权和调用日志。',
			en: 'Installed packages, grants, and invocation logs.'
		}
	},
	flow: {
		name: { zh: 'Flow 文档与协作', en: 'Flow' },
		desc: {
			zh: 'Flow 页面、协作文档、数据集合、评论与分享。',
			en: 'Flow pages, objects, collections, comments, and sharing.'
		}
	},
	forms: {
		name: { zh: '万能表单', en: 'Forms' },
		desc: {
			zh: '表单结构、字段、视图、业务记录与附件。',
			en: 'Forms, fields, views, records, and attachments.'
		}
	},
	governance: {
		name: { zh: '协作治理', en: 'Governance' },
		desc: {
			zh: '提案、投票、否决权、影响评审与审计报告。',
			en: 'Proposals, voting, vetoes, impact reviews, and audits.'
		}
	},
	integrations: {
		name: { zh: '集成与搜索', en: 'Integrations & Search' },
		desc: {
			zh: '工作区搜索、Webhook 通知与外部集成。',
			en: 'Workspace search, webhooks, and external integrations.'
		}
	},
	issues: {
		name: { zh: '工作项', en: 'Work items' },
		desc: {
			zh: '项目中的工作项、状态流转、标签与评论。',
			en: 'Project work items, labels, and comments.'
		}
	},
	layouts: {
		name: { zh: '界面布局', en: 'Layouts' },
		desc: {
			zh: '控制台页面布局、组件与插槽放置位置。',
			en: 'Console layouts, components, and slot placements.'
		}
	},
	legacy_plugins: {
		name: { zh: '旧版插件', en: 'Legacy plugins' },
		desc: {
			zh: '为兼容保留的历史插件记录。',
			en: 'Historical plugin records kept for compatibility.'
		}
	},
	nav: {
		name: { zh: '导航菜单', en: 'Navigation' },
		desc: { zh: '工作区和项目的侧栏导航菜单配置。', en: 'Workspace and project navigation menus.' }
	},
	navigation: {
		name: { zh: '导航菜单', en: 'Navigation' },
		desc: { zh: '工作区和项目的侧栏导航菜单配置。', en: 'Workspace and project navigation menus.' }
	},
	packages: {
		name: { zh: '插件包库', en: 'Packages' },
		desc: {
			zh: '工作区已上传和导入的插件包管理。',
			en: 'Uploaded and imported workspace packages.'
		}
	},
	planning: {
		name: { zh: '迭代与计划', en: 'Planning' },
		desc: {
			zh: '迭代周期、里程碑、复盘与排期统计。',
			en: 'Sprints, milestones, retrospectives, and schedules.'
		}
	},
	projects: {
		name: { zh: '项目配置', en: 'Projects' },
		desc: {
			zh: '项目设置、业务域、资源链接、项目类型与检查结果。',
			en: 'Project settings, domains, resources, types, and checks.'
		}
	},
	search: {
		name: { zh: '全局搜索', en: 'Search' },
		desc: { zh: '跨工作区与项目的检索能力。', en: 'Search across workspace and project data.' }
	},
	site: {
		name: { zh: '对外站点访问', en: 'Public site' },
		desc: {
			zh: '访客在已发布站点中浏览和提交的数据。',
			en: 'Pages and submissions exposed to site visitors.'
		}
	},
	sites: {
		name: { zh: '对外站点管理', en: 'Sites' },
		desc: {
			zh: '站点配置、对外页面、数据绑定与发布状态。',
			en: 'Sites, public pages, data bindings, and publishing.'
		}
	},
	system: {
		name: { zh: '系统状态', en: 'System' },
		desc: { zh: '实例运行状态与全局系统配置。', en: 'Instance status and system settings.' }
	},
	tasks: {
		name: { zh: '自动化任务', en: 'Tasks' },
		desc: {
			zh: '分派给机器人和运行器的自动化任务。',
			en: 'Automated tasks delivered to bots and runners.'
		}
	},
	uploads: {
		name: { zh: '文件上传', en: 'Uploads' },
		desc: { zh: '上传到工作区的媒体与附件文件。', en: 'Files uploaded to the workspace.' }
	},
	work_items: {
		name: { zh: '工作项', en: 'Work items' },
		desc: {
			zh: '项目的工作项、看板、标签与评论。',
			en: 'Project work items, boards, labels, and comments.'
		}
	},
	workspace: {
		name: { zh: '工作区管理', en: 'Workspace' },
		desc: {
			zh: '工作区基本信息、成员与全局设置。',
			en: 'Workspace settings, members, and configuration.'
		}
	}
};

/** Exact human labels for capabilities where phrasing benefits from domain-specific clarity. */
const EXACT_CAPABILITIES: Record<string, Bilingual> = {
	// Forms
	'forms.forms.read': {
		zh: '读取表单结构、字段定义与关联关系',
		en: 'Read forms, fields, and relations'
	},
	'forms.forms.create': { zh: '创建或复制新表单', en: 'Create or duplicate forms' },
	'forms.forms.update': { zh: '修改表单结构与字段配置', en: 'Update form schemas and fields' },
	'forms.forms.delete': { zh: '删除或归档表单', en: 'Delete or archive forms' },
	'forms.forms.restore': { zh: '恢复已归档的表单', en: 'Restore archived forms' },
	'forms.records.read': {
		zh: '读取表单业务记录与统计聚合',
		en: 'Read form records and aggregates'
	},
	'forms.records.create': { zh: '新建表单业务记录', en: 'Create form records' },
	'forms.records.update': {
		zh: '修改表单记录内容与关联子表',
		en: 'Update form records and child links'
	},
	'forms.records.delete': { zh: '删除表单业务记录', en: 'Delete form records' },
	'forms.records.restore': { zh: '恢复已删除的表单记录', en: 'Restore deleted form records' },
	'forms.records.recalculate': {
		zh: '重新计算表单记录公式与规则',
		en: 'Recalculate form formulas and rules'
	},
	'forms.record_comments.read': { zh: '读取表单记录评论', en: 'Read comments on form records' },
	'forms.record_comments.create': {
		zh: '在表单记录下发表评论',
		en: 'Post comments on form records'
	},
	'forms.views.read': { zh: '读取表单视图配置', en: 'Read form views' },
	'forms.views.create': { zh: '创建表单视图', en: 'Create form views' },
	'forms.views.update': { zh: '修改表单视图配置', en: 'Update form views' },
	'forms.views.delete': { zh: '删除表单视图', en: 'Delete form views' },
	'forms.attachments.read': { zh: '读取表单附件与文件清单', en: 'Read form attachments' },
	'forms.attachments.create': { zh: '上传表单附件文件', en: 'Upload form attachments' },
	'forms.attachments.delete': { zh: '删除表单附件文件', en: 'Delete form attachments' },
	'forms.attachments.restore': {
		zh: '恢复已删除的表单附件',
		en: 'Restore deleted form attachments'
	},
	'forms.attachments.export': { zh: '打包导出表单附件', en: 'Export form attachment packages' },
	'forms.exports.read': { zh: '查看表单导出任务状态', en: 'View form export jobs' },
	'forms.exports.export': { zh: '导出表单业务数据', en: 'Export form data' },
	'forms.imports.read': {
		zh: '预览表单导入任务与映射模板',
		en: 'Preview form imports and templates'
	},
	'forms.imports.create': { zh: '批量导入表单记录', en: 'Import form records in bulk' },
	'forms.imports.delete': {
		zh: '删除表单导入映射模板',
		en: 'Delete form import mapping templates'
	},
	'forms.field_types.read': {
		zh: '读取可用字段类型与校验能力',
		en: 'Read available form field types'
	},
	'forms.permissions.read': { zh: '读取表单权限策略', en: 'Read form permission policies' },
	'forms.secrets.read': { zh: '读取表单加密字段内容', en: 'Read form secret fields' },

	// Work items / Issues
	'work_items.items.read': {
		zh: '读取项目工作项、看板与活动记录',
		en: 'Read work items, boards, and activity'
	},
	'work_items.items.create': { zh: '创建新工作项', en: 'Create work items' },
	'work_items.items.update': {
		zh: '修改工作项属性、状态与标签',
		en: 'Update work items, status, and labels'
	},
	'work_items.items.delete': { zh: '删除工作项', en: 'Delete work items' },
	'work_items.comments.read': { zh: '读取工作项评论', en: 'Read work item comments' },
	'work_items.comments.create': { zh: '发表工作项评论', en: 'Post work item comments' },
	'work_items.comments.update': { zh: '编辑工作项评论', en: 'Edit work item comments' },
	'work_items.comments.delete': { zh: '删除工作项评论', en: 'Delete work item comments' },
	'work_items.labels.read': { zh: '读取项目标签列表', en: 'Read work item labels' },

	// Flow
	'flow.objects.read': {
		zh: '读取 Flow 页面内容、历史与关联关系',
		en: 'Read Flow pages, history, and relations'
	},
	'flow.objects.create': { zh: '创建新的 Flow 页面或对象', en: 'Create Flow pages and objects' },
	'flow.objects.update': {
		zh: '编辑 Flow 页面内容、外观与引用',
		en: 'Update Flow page content, appearance, and references'
	},
	'flow.objects.restore': { zh: '从历史版本恢复 Flow 页面', en: 'Restore Flow pages from history' },
	'flow.collections.read': { zh: '查询 Flow 数据集合内容', en: 'Query Flow collections' },
	'flow.collections.create': {
		zh: '在 Flow 集合中创建记录',
		en: 'Create records in Flow collections'
	},
	'flow.comments.read': { zh: '读取 Flow 页面评论', en: 'Read Flow comments' },
	'flow.comments.create': { zh: '发表 Flow 页面评论', en: 'Post Flow comments' },
	'flow.comments.update': { zh: '编辑或解决 Flow 评论', en: 'Edit or resolve Flow comments' },
	'flow.comments.delete': { zh: '删除 Flow 评论', en: 'Delete Flow comments' },
	'flow.conversions.read': { zh: '查看 Flow 文档转换任务', en: 'View Flow conversion jobs' },
	'flow.conversions.create': {
		zh: '将 Flow 文档转换为结构化记录',
		en: 'Convert Flow pages to structured records'
	},
	'flow.exports.read': { zh: '查看 Flow 导出任务', en: 'View Flow export jobs' },
	'flow.exports.create': { zh: '导出 Flow 页面与文档包', en: 'Export Flow pages and packages' },
	'flow.grants.read': { zh: '读取 Flow 协作者授权', en: 'Read Flow access grants' },
	'flow.scopes.read': {
		zh: '搜索并浏览 Flow 工作区目录',
		en: 'Browse and search Flow workspace scopes'
	},
	'flow.share_links.read': { zh: '查看 Flow 分享链接', en: 'View Flow share links' },
	'flow.share_links.revoke': { zh: '撤销 Flow 分享链接', en: 'Revoke Flow share links' },

	// Governance
	'governance.proposals.read': {
		zh: '读取治理提案、时间线与关联工作项',
		en: 'Read proposals, timelines, and linked work items'
	},
	'governance.proposals.create': { zh: '发起新的治理提案', en: 'Create governance proposals' },
	'governance.proposals.update': {
		zh: '编辑提案内容与关联工作项',
		en: 'Update proposals and linked work items'
	},
	'governance.proposals.delete': { zh: '删除治理提案', en: 'Delete governance proposals' },
	'governance.proposals.submit': { zh: '正式提交提案进入评审', en: 'Submit proposals for review' },
	'governance.proposals.start_voting': {
		zh: '启动治理提案的正式投票',
		en: 'Start voting on a proposal'
	},
	'governance.proposals.archive': { zh: '归档治理提案', en: 'Archive governance proposals' },
	'governance.votes.read': { zh: '查看提案投票结果', en: 'Read proposal votes' },
	'governance.votes.create': { zh: '对治理提案进行投票', en: 'Cast votes on proposals' },
	'governance.votes.delete': { zh: '撤回提案投票', en: 'Remove proposal votes' },
	'governance.vetoes.read': { zh: '查看提案否决记录', en: 'Read proposal vetoes' },
	'governance.vetoes.create': { zh: '对提案发起否决', en: 'File a veto on a proposal' },
	'governance.vetoes.delete': { zh: '撤销提案否决', en: 'Withdraw a veto' },
	'governance.vetoes.escalate': { zh: '将否决升级为投票表决', en: 'Escalate a veto to a vote' },
	'governance.decisions.read': { zh: '读取治理决议记录', en: 'Read governance decisions' },
	'governance.config.read': { zh: '读取项目治理规则配置', en: 'Read governance configuration' },
	'governance.impact_reviews.read': {
		zh: '查看提案影响评审与参与人',
		en: 'Read impact reviews and participants'
	},
	'governance.impact_reviews.create': { zh: '发起提案影响评审', en: 'Create impact reviews' },
	'governance.impact_reviews.update': {
		zh: '更新影响评审内容与参与人',
		en: 'Update impact reviews and participants'
	},
	'governance.impact_reviews.delete': { zh: '删除影响评审', en: 'Delete impact reviews' },
	'governance.proposal_comments.read': { zh: '读取提案讨论评论', en: 'Read proposal comments' },
	'governance.proposal_comments.create': { zh: '发表提案讨论评论', en: 'Post proposal comments' },
	'governance.proposal_comments.delete': { zh: '删除提案评论', en: 'Delete proposal comments' },
	'governance.proposal_templates.read': { zh: '读取提案模板', en: 'Read proposal templates' },
	'governance.proposal_templates.update': { zh: '修改提案模板', en: 'Update proposal templates' },
	'governance.proposal_templates.delete': { zh: '删除提案模板', en: 'Delete proposal templates' },
	'governance.audit_reports.read': { zh: '查看治理审计报告', en: 'Read governance audit reports' },
	'governance.audit_reports.create': {
		zh: '生成治理审计报告',
		en: 'Generate governance audit reports'
	},
	'governance.ai_participants.read': {
		zh: '读取 AI 参与治理的反馈与统计',
		en: 'Read AI governance feedback and alignment stats'
	},

	// Planning
	'planning.sprints.read': {
		zh: '读取迭代列表、统计与复盘信息',
		en: 'Read sprints, stats, and retrospectives'
	},
	'planning.sprints.create': { zh: '创建新迭代周期', en: 'Create sprints' },
	'planning.sprints.update': {
		zh: '调整迭代配置与包含的工作项',
		en: 'Update sprints and assigned work items'
	},
	'planning.sprints.delete': { zh: '删除迭代周期', en: 'Delete sprints' },

	// Projects & Domains
	'projects.projects.read': {
		zh: '读取项目详情、上下文与发布就绪状态',
		en: 'Read project details and context'
	},
	'projects.projects.update': { zh: '修改项目名称与基础配置', en: 'Update project settings' },
	'projects.project_types.read': { zh: '读取项目类型模板', en: 'Read project types' },
	'projects.domains.read': { zh: '读取项目业务域与成员', en: 'Read project domains and members' },
	'projects.domains.create': { zh: '新建项目业务域', en: 'Create project domains' },
	'projects.domains.update': { zh: '修改项目业务域配置', en: 'Update project domains' },
	'projects.domains.delete': { zh: '删除项目业务域', en: 'Delete project domains' },
	'projects.resources.read': { zh: '读取项目资源链接列表', en: 'Read project resources' },
	'projects.resources.create': { zh: '添加项目资源链接', en: 'Create project resources' },
	'projects.resources.update': { zh: '修改项目资源链接', en: 'Update project resources' },
	'projects.resources.delete': { zh: '删除项目资源链接', en: 'Delete project resources' },
	'projects.check_results.read': { zh: '读取自动化检查结果', en: 'Read check results' },
	'projects.check_results.create': { zh: '上报自动化检查结果', en: 'Report check results' },

	// Layouts
	'layouts.layouts.read': { zh: '读取控制台布局定义', en: 'Read console layouts' },
	'layouts.layouts.create': { zh: '创建控制台布局', en: 'Create console layouts' },
	'layouts.layouts.update': { zh: '更新控制台布局', en: 'Update console layouts' },
	'layouts.layouts.delete': { zh: '删除控制台布局', en: 'Delete console layouts' },
	'layouts.placements.read': { zh: '查看布局插槽放置状态', en: 'Read layout slot placements' },
	'layouts.placements.create': {
		zh: '将布局放置到控制台插槽',
		en: 'Place layouts into console slots'
	},
	'layouts.placements.update': {
		zh: '调整控制台插槽布局顺序',
		en: 'Update layout slot placements'
	},
	'layouts.placements.delete': {
		zh: '移除控制台插槽中的布局',
		en: 'Remove layout slot placements'
	},
	'layouts.components.read': { zh: '读取可用布局组件目录', en: 'Read available layout components' },
	'layouts.slots.read': { zh: '读取可用控制台插槽列表', en: 'Read available console slots' },

	// Navigation
	'nav.project_menu.read': { zh: '读取项目侧栏导航菜单', en: 'Read project navigation menu' },
	'nav.project_config.read': { zh: '读取项目导航配置', en: 'Read project navigation settings' },
	'nav.project_config.update': {
		zh: '修改项目导航菜单配置',
		en: 'Update project navigation settings'
	},
	'nav.project_config.delete': {
		zh: '重置项目导航菜单配置',
		en: 'Reset project navigation settings'
	},
	'nav.workspace_menu.read': { zh: '读取工作区导航菜单', en: 'Read workspace navigation menu' },
	'nav.workspace_config.read': {
		zh: '读取工作区导航配置',
		en: 'Read workspace navigation settings'
	},

	// Sites
	'sites.sites.read': { zh: '读取项目对外站点配置', en: 'Read project sites' },
	'sites.sites.create': { zh: '创建项目对外站点', en: 'Create project sites' },
	'sites.sites.update': {
		zh: '更新对外站点配置与发布状态',
		en: 'Update site settings and publishing'
	},
	'sites.pages.read': { zh: '读取站点页面清单', en: 'Read site pages' },
	'sites.pages.create': { zh: '新增站点页面', en: 'Create site pages' },
	'sites.pages.update': { zh: '编辑站点页面内容与路由', en: 'Update site pages' },
	'sites.pages.delete': { zh: '删除站点页面', en: 'Delete site pages' },
	'sites.bindings.read': { zh: '读取站点数据绑定关系', en: 'Read site data bindings' },
	'sites.roles.read': { zh: '读取站点访问角色定义', en: 'Read site visitor and operator roles' },

	// Alerts, Tasks, Search, Catalogue
	'alerts.issue_alerts.read': {
		zh: '读取关联到工作项的安全告警',
		en: 'Read alerts linked to work items'
	},
	'tasks.tasks.read': { zh: '查看自动化执行任务状态', en: 'Read automated tasks' },
	'integrations.search.read': {
		zh: '在工作区中执行全局搜索',
		en: 'Search across workspace content'
	},
	'catalogue.capabilities.read': {
		zh: '读取平台能力目录',
		en: 'Read platform capability catalogue'
	},
	'catalogue.openapi.read': {
		zh: '读取平台接口规范文档',
		en: 'Read platform OpenAPI specification'
	}
};

const RESOURCE_LABELS: Record<string, Bilingual> = {
	ai_participants: { zh: 'AI 参与者', en: 'AI participants' },
	alert_rules: { zh: '告警规则', en: 'alert rules' },
	alerts: { zh: '告警', en: 'alerts' },
	attachments: { zh: '附件', en: 'attachments' },
	audit_reports: { zh: '审计报告', en: 'audit reports' },
	bindings: { zh: '数据绑定', en: 'data bindings' },
	bot_connections: { zh: '机器人连接', en: 'bot connections' },
	bots: { zh: '机器人', en: 'bots' },
	capabilities: { zh: '能力清单', en: 'capabilities' },
	check_results: { zh: '检查结果', en: 'check results' },
	collections: { zh: '数据集合', en: 'collections' },
	comments: { zh: '评论', en: 'comments' },
	components: { zh: '组件', en: 'components' },
	config: { zh: '配置', en: 'configuration' },
	conversions: { zh: '文档转换', en: 'conversions' },
	decisions: { zh: '治理决议', en: 'decisions' },
	domains: { zh: '业务域', en: 'domains' },
	drafts: { zh: '草稿', en: 'drafts' },
	exports: { zh: '数据导出', en: 'exports' },
	field_types: { zh: '字段类型', en: 'field types' },
	forms: { zh: '表单', en: 'forms' },
	grants: { zh: '授权', en: 'grants' },
	impact_reviews: { zh: '影响评审', en: 'impact reviews' },
	imports: { zh: '数据导入', en: 'imports' },
	installations: { zh: '插件安装', en: 'installations' },
	issue_alerts: { zh: '工作项告警', en: 'work item alerts' },
	items: { zh: '工作项', en: 'work items' },
	labels: { zh: '标签', en: 'labels' },
	layouts: { zh: '布局', en: 'layouts' },
	members: { zh: '成员', en: 'members' },
	milestones: { zh: '里程碑', en: 'milestones' },
	notifications: { zh: '通知', en: 'notifications' },
	objects: { zh: '文档对象', en: 'objects' },
	openapi: { zh: '接口规范', en: 'OpenAPI spec' },
	package_uploads: { zh: '插件包提交', en: 'package uploads' },
	packages: { zh: '插件包', en: 'packages' },
	pages: { zh: '页面', en: 'pages' },
	permissions: { zh: '权限策略', en: 'permissions' },
	placements: { zh: '插槽放置', en: 'placements' },
	project_config: { zh: '项目导航配置', en: 'project navigation config' },
	project_menu: { zh: '项目导航菜单', en: 'project menu' },
	project_types: { zh: '项目类型', en: 'project types' },
	projects: { zh: '项目', en: 'projects' },
	proposal_comments: { zh: '提案评论', en: 'proposal comments' },
	proposal_templates: { zh: '提案模板', en: 'proposal templates' },
	proposals: { zh: '治理提案', en: 'proposals' },
	record_comments: { zh: '记录评论', en: 'record comments' },
	records: { zh: '业务记录', en: 'records' },
	resources: { zh: '项目资源', en: 'resources' },
	roles: { zh: '角色', en: 'roles' },
	scopes: { zh: '目录范围', en: 'scopes' },
	search: { zh: '全局搜索', en: 'search' },
	secrets: { zh: '加密字段', en: 'secret fields' },
	settings: { zh: '设置', en: 'settings' },
	share_links: { zh: '分享链接', en: 'share links' },
	sites: { zh: '对外站点', en: 'sites' },
	slots: { zh: '界面插槽', en: 'slots' },
	sources: { zh: '来源', en: 'sources' },
	sprints: { zh: '迭代周期', en: 'sprints' },
	tasks: { zh: '任务', en: 'tasks' },
	uploads: { zh: '上传文件', en: 'uploads' },
	vetoes: { zh: '否决记录', en: 'vetoes' },
	views: { zh: '视图', en: 'views' },
	votes: { zh: '投票', en: 'votes' },
	webhooks: { zh: 'Webhook', en: 'webhooks' },
	workspace_config: { zh: '工作区导航配置', en: 'workspace navigation config' },
	workspace_menu: { zh: '工作区导航菜单', en: 'workspace menu' }
};

const VERB_LABELS: Record<string, Bilingual> = {
	read: { zh: '读取', en: 'Read' },
	create: { zh: '创建', en: 'Create' },
	update: { zh: '修改', en: 'Update' },
	delete: { zh: '删除', en: 'Delete' },
	restore: { zh: '恢复', en: 'Restore' },
	export: { zh: '导出', en: 'Export' },
	import: { zh: '导入', en: 'Import' },
	submit: { zh: '提交', en: 'Submit' },
	approve: { zh: '审批', en: 'Approve' },
	reject: { zh: '拒绝', en: 'Reject' },
	revoke: { zh: '撤销', en: 'Revoke' },
	archive: { zh: '归档', en: 'Archive' },
	escalate: { zh: '升级处理', en: 'Escalate' },
	start_voting: { zh: '启动投票', en: 'Start voting on' },
	recalculate: { zh: '重新计算', en: 'Recalculate' },
	publish: { zh: '发布', en: 'Publish' },
	rotate: { zh: '轮换密钥', en: 'Rotate' },
	run: { zh: '执行', en: 'Run' },
	manage: { zh: '管理', en: 'Manage' },
	admin: { zh: '管理', en: 'Administer' },
	sign: { zh: '签发链接', en: 'Sign' },
	connect: { zh: '连接', en: 'Connect' },
	report: { zh: '上报', en: 'Report' }
};

function humanizeToken(token: string): string {
	return token
		.replace(/[/_-]+/g, ' ')
		.trim()
		.replace(/\b\w/g, (ch) => ch.toUpperCase());
}

/** Human-readable name and description for a capability area (`forms`, `governance`, etc.). */
export function describeArea(
	area: string,
	locale: string | null | undefined
): { name: string; description: string } {
	const lang = normalizeLang(locale);
	const found = AREAS[area];
	if (found) {
		return { name: found.name[lang], description: found.desc[lang] };
	}
	return {
		name: humanizeToken(area),
		description: ''
	};
}

/**
 * Translates any Sylvode capability ID (or operation ID with `/subaction`) into a clear,
 * plain-language Chinese or English description. Never returns a raw dotted slug.
 */
export function describeCapability(
	capabilityId: string,
	locale: string | null | undefined
): string {
	const lang = normalizeLang(locale);
	const trimmed = capabilityId.trim();
	if (!trimmed) return '';

	// Strip optional `/subaction` suffix when matching capability-level labels.
	const [baseId = trimmed] = trimmed.split('/', 2);
	const exact = EXACT_CAPABILITIES[baseId];
	if (exact) return exact[lang];

	const parts = baseId.split('.').filter(Boolean);
	if (parts.length >= 3) {
		const [area, resource, ...rest] = parts;
		const verbKey = rest.join('_');
		const verb = VERB_LABELS[verbKey];
		const res = RESOURCE_LABELS[resource];
		const areaInfo = AREAS[area];

		const verbText = verb
			? verb[lang]
			: lang === 'zh'
				? `操作（${humanizeToken(verbKey)}）`
				: humanizeToken(verbKey);
		const resText = res
			? res[lang]
			: areaInfo
				? `${areaInfo.name[lang]} · ${humanizeToken(resource)}`
				: humanizeToken(resource);

		if (lang === 'zh') {
			const prefix = areaInfo && !resText.includes(areaInfo.name.zh) ? `${areaInfo.name.zh}：` : '';
			return `${prefix}${verbText}${resText}`;
		}
		const areaPrefix =
			areaInfo && !resText.toLowerCase().includes(areaInfo.name.en.toLowerCase())
				? ` (${areaInfo.name.en})`
				: '';
		return `${verbText} ${resText}${areaPrefix}`;
	}

	if (parts.length === 2) {
		const [area, second] = parts;
		const areaInfo = AREAS[area];
		const secondLabel =
			RESOURCE_LABELS[second]?.[lang] ?? VERB_LABELS[second]?.[lang] ?? humanizeToken(second);
		if (areaInfo) {
			return lang === 'zh'
				? `${areaInfo.name.zh}：${secondLabel}`
				: `${areaInfo.name.en}: ${secondLabel}`;
		}
		return `${humanizeToken(area)}: ${secondLabel}`;
	}

	return humanizeToken(baseId);
}
