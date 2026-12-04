import {
	settingsSections,
	type ProjectSettingsGroup,
	type ProjectSettingsIcon
} from '../project/nav';
import type { RouteContext, SettingsGroup } from './route-map';

export interface SettingsViewer {
	/** Instance admin (`isAdminUser`). */
	instanceAdmin: boolean;
	/** Owner or admin of `workspace` (the role tracker's rule). */
	workspaceAdmin: boolean;
	/** Personal Flow is available to the user. */
	personalFlow: boolean;
	/** The current scope's workspace; null in the personal scope. */
	workspace: { id: string; name: string } | null;
	/** Set on project settings routes: the section list then shows the project group only. */
	project?: { workspaceId: string; id: string; name: string; typeKey: string } | null;
}

export type SettingsSectionIcon =
	| ProjectSettingsIcon
	| 'user'
	| 'package'
	| 'users'
	| 'activity'
	| 'git-branch'
	| 'workflow'
	| 'layout-dashboard'
	| 'settings';

export interface SettingsSectionModel {
	id: string;
	/** i18n key of the label. */
	labelKey: string;
	href: string;
	/** Leaves settings mode (an outbound link). */
	external?: boolean;
	/** Optional visual icon for settings rows. */
	icon?: SettingsSectionIcon;
	/** Optional subgroup caption within settings. */
	subgroupKey?: string;
	/** Additional route section ids that map to this nav item. */
	alsoMatches?: readonly string[];
}

export interface SettingsGroupModel {
	id: SettingsGroup;
	/** i18n key of the group caption. */
	labelKey: string;
	/** Name shown next to the caption (workspace or project name). */
	caption?: string;
	/** Personal scope: the group is one row that opens the scope switcher. */
	chooseWorkspace?: boolean;
	sections: SettingsSectionModel[];
}

const GROUP_KEYS: Record<SettingsGroup, string> = {
	account: 'shell.sections.groups.account',
	workspace: 'shell.sections.groups.workspace',
	instance: 'shell.sections.groups.instance',
	project: 'shell.sections.groups.project'
};

const PROJECT_SUBGROUP_KEYS: Record<ProjectSettingsGroup, string> = {
	general: 'uxP4.projectSettings.groupGeneral',
	automation: 'shell.sections.groups.projectAutomation',
	alerts: 'shell.sections.groups.projectAlerts',
	structure: 'shell.sections.groups.projectStructure'
};

const WORKSPACE_SUBGROUP_KEYS = {
	general: 'uxP4.settings.subgroups.general',
	membersAccess: 'uxP4.settings.subgroups.membersAccess',
	automation: 'uxP4.settings.subgroups.automation',
	structure: 'uxP4.settings.subgroups.structure'
} as const;

/** The groups and sections the viewer may see, in display order. */
export function settingsGroups(viewer: SettingsViewer): SettingsGroupModel[] {
	if (viewer.project) {
		const p = viewer.project;
		if (!viewer.workspaceAdmin) return [];
		const base = `/workspace/${encodeURIComponent(p.workspaceId)}/projects/${encodeURIComponent(p.id)}`;
		return [
			{
				id: 'project',
				labelKey: GROUP_KEYS.project,
				caption: p.name,
				sections: settingsSections(p.typeKey, true, { base }).map((s) => ({
					id: s.id,
					labelKey: s.labelKey,
					href: s.href,
					icon: s.icon,
					subgroupKey: PROJECT_SUBGROUP_KEYS[s.group],
					alsoMatches: s.alsoMatches
				}))
			}
		];
	}

	const groups: SettingsGroupModel[] = [];
	const account: SettingsSectionModel[] = [
		{ id: 'profile', labelKey: 'shell.sections.profile', href: '/settings', icon: 'user' }
	];
	if (viewer.personalFlow)
		account.push({
			id: 'flow-packages',
			labelKey: 'shell.sections.flowPackages',
			href: '/flow/package',
			external: true,
			icon: 'package'
		});
	groups.push({ id: 'account', labelKey: GROUP_KEYS.account, sections: account });

	if (!viewer.workspace) {
		groups.push({
			id: 'workspace',
			labelKey: GROUP_KEYS.workspace,
			chooseWorkspace: true,
			sections: []
		});
	} else if (viewer.workspaceAdmin) {
		const base = `/workspace/${encodeURIComponent(viewer.workspace.id)}`;
		groups.push({
			id: 'workspace',
			labelKey: GROUP_KEYS.workspace,
			caption: viewer.workspace.name,
			sections: [
				{
					id: 'general',
					labelKey: 'shell.sections.general',
					href: `${base}/settings`,
					icon: 'sliders',
					subgroupKey: WORKSPACE_SUBGROUP_KEYS.general
				},
				{
					id: 'members',
					labelKey: 'shell.sections.members',
					href: `${base}/members`,
					icon: 'users',
					subgroupKey: WORKSPACE_SUBGROUP_KEYS.membersAccess
				},
				{
					id: 'drafts',
					labelKey: 'shell.sections.drafts',
					href: `${base}/settings/drafts`,
					icon: 'inbox',
					subgroupKey: WORKSPACE_SUBGROUP_KEYS.membersAccess
				},
				{
					id: 'webhooks',
					labelKey: 'shell.sections.webhooks',
					href: `${base}/webhooks`,
					icon: 'webhook',
					subgroupKey: WORKSPACE_SUBGROUP_KEYS.automation
				},
				{
					id: 'connections',
					labelKey: 'nav.connections',
					href: `${base}/connections`,
					icon: 'activity',
					subgroupKey: WORKSPACE_SUBGROUP_KEYS.automation
				},
				{
					id: 'workflows',
					labelKey: 'shell.sections.workflows',
					href: `${base}/workflows`,
					icon: 'git-branch',
					subgroupKey: WORKSPACE_SUBGROUP_KEYS.automation
				},
				{
					id: 'flow',
					labelKey: 'shell.sections.flow',
					href: `${base}/settings/flow`,
					icon: 'workflow',
					subgroupKey: WORKSPACE_SUBGROUP_KEYS.structure
				},
				{
					id: 'navigation',
					labelKey: 'shell.sections.navigation',
					href: `${base}/settings/navigation`,
					icon: 'compass',
					subgroupKey: WORKSPACE_SUBGROUP_KEYS.structure
				},
				{
					id: 'installations',
					labelKey: 'uxPluginsNav.nav.installedPlugins',
					href: `${base}/settings/installations`,
					icon: 'puzzle',
					subgroupKey: WORKSPACE_SUBGROUP_KEYS.structure
				}
			]
		});
	}

	if (viewer.instanceAdmin)
		groups.push({
			id: 'instance',
			labelKey: GROUP_KEYS.instance,
			sections: [
				{
					id: 'dashboard',
					labelKey: 'shell.sections.dashboard',
					href: '/admin',
					icon: 'layout-dashboard'
				},
				{
					id: 'users',
					labelKey: 'shell.sections.users',
					href: '/admin/users',
					icon: 'users'
				},
				{
					id: 'system',
					labelKey: 'shell.sections.system',
					href: '/admin/settings',
					icon: 'settings'
				}
			]
		});
	return groups;
}

/**
 * The section a route belongs to, looked up in the viewer's groups. Null outside settings mode,
 * and for routes whose section is not listed (for example the `/admin/ui` gallery).
 */
export function sectionFor(
	ctx: RouteContext,
	groups: readonly SettingsGroupModel[]
): { group: SettingsGroupModel; section: SettingsSectionModel } | null {
	if (!ctx.settings) return null;
	const { group: groupId, section: sectionId } = ctx.settings;
	const group = groups.find((g) => g.id === groupId);
	const section = group?.sections.find(
		(s) => s.id === sectionId || Boolean(s.alsoMatches?.includes(sectionId))
	);
	return group && section ? { group, section } : null;
}
