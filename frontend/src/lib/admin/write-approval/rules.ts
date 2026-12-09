// What the "Write approval" dialog of a bot token shows and sends. The server holds the rule
// (a project override beats the bot-wide default; no row means no approval); these helpers keep the
// screen and the request in step with it.

import type { BotWriteApproval } from '#lib/api/bots.js';

/** What one project says: follow the default, always ask, or never ask. */
export type ProjectChoice = 'inherit' | 'require' | 'allow';

export const PROJECT_CHOICES: readonly ProjectChoice[] = ['inherit', 'require', 'allow'];

export interface ApprovalForm {
	default: boolean;
	/** Project id -> choice; a project without an entry follows the default. */
	projects: Record<string, ProjectChoice>;
}

export function isProjectChoice(value: unknown): value is ProjectChoice {
	return PROJECT_CHOICES.includes(value as ProjectChoice);
}

export function formFromApproval(saved: BotWriteApproval): ApprovalForm {
	const projects: Record<string, ProjectChoice> = {};
	for (const rule of saved.projects) {
		if (rule.required === true) projects[rule.project_id] = 'require';
		else if (rule.required === false) projects[rule.project_id] = 'allow';
	}
	return { default: saved.default, projects };
}

export function withProjectChoice(
	form: ApprovalForm,
	projectId: string,
	choice: ProjectChoice
): ApprovalForm {
	const projects = { ...form.projects };
	if (choice === 'inherit') delete projects[projectId];
	else projects[projectId] = choice;
	return { ...form, projects };
}

/**
 * The request that turns `before` into `after`: the default always, and only the projects whose
 * choice changed (`null` removes an override).
 */
export function approvalRequest(before: ApprovalForm, after: ApprovalForm): BotWriteApproval {
	const ids = new Set([...Object.keys(before.projects), ...Object.keys(after.projects)]);
	const projects: BotWriteApproval['projects'] = [];
	for (const id of [...ids].sort()) {
		const was = before.projects[id] ?? 'inherit';
		const now = after.projects[id] ?? 'inherit';
		if (was === now) continue;
		projects.push({ project_id: id, required: now === 'inherit' ? null : now === 'require' });
	}
	return { default: after.default, projects };
}

/** Whether any of the bot's writes can wait for approval under this form. */
export function gatesAnything(form: ApprovalForm): boolean {
	return form.default || Object.values(form.projects).includes('require');
}

/** Whether the form differs from the last loaded state. */
export function hasApprovalChanges(before: ApprovalForm, after: ApprovalForm): boolean {
	return before.default !== after.default || approvalRequest(before, after).projects.length > 0;
}
