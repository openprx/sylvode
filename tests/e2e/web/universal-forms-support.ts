import { expect, type APIRequestContext, type Page } from '@playwright/test';

/**
 * Shared setup for the universal-forms Web E2E specs.
 *
 * CI-verified only: these specs need the Web E2E stack (API, PostgreSQL, built frontend).
 * They register through the instance admin the stack creates, then build their own workspace,
 * `custom_form` project and schema v2 form. They do not use the retired demo seed.
 */

export type LoginData = {
	tokens: { access_token: string; refresh_token: string };
	user: { id: string };
};

type Envelope<T> = { code: number; message: string; data: T };

export type FormsWorld = {
	owner: LoginData;
	auth: { Authorization: string };
	workspaceId: string;
	projectId: string;
};

export type UniversalForm = {
	id: string;
	key: string;
	name: string;
	schema_version: number;
	schema: { fields?: Array<Record<string, unknown>> };
};

export function runToken(prefix: string): string {
	return `${prefix}${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`;
}

export async function unwrap<T>(
	response: Awaited<ReturnType<APIRequestContext['get']>>
): Promise<T> {
	expect(response.ok(), `${response.url()} answered HTTP ${response.status()}`).toBe(true);
	const body = (await response.json()) as Envelope<T>;
	expect(body.code, `${response.url()} code ${body.code}`).toBe(0);
	return body.data;
}

async function login(
	request: APIRequestContext,
	who: { email: string; password: string }
): Promise<LoginData> {
	return unwrap<LoginData>(await request.post('/api/v1/auth/login', { data: who }));
}

async function instanceAdmin(request: APIRequestContext, tag: string): Promise<LoginData> {
	if (process.env.ADMIN_EMAIL && process.env.ADMIN_PASSWORD) {
		return login(request, {
			email: process.env.ADMIN_EMAIL,
			password: process.env.ADMIN_PASSWORD
		});
	}
	const admin = {
		email: `uf-admin-${tag}@e2e.sylvode.test`,
		password: `UfAdmin-${tag}-1!`
	};
	await unwrap(
		await request.post('/api/v1/auth/register', { data: { ...admin, name: 'Forms Admin' } })
	);
	return login(request, admin);
}

/** A v2 field. `field_id` is lowercase and at least 8 characters, as the schema requires. */
export function formField(
	fieldId: string,
	key: string,
	label: string,
	type: string,
	extra: Record<string, unknown> = {}
): Record<string, unknown> {
	return { field_id: fieldId, key, label, type, ...extra };
}

export function schemaV2(fields: Array<Record<string, unknown>>): {
	version: string;
	fields: Array<Record<string, unknown>>;
} {
	return { version: 'sv.form.schema.v2', fields };
}

/**
 * Owner, workspace and one `custom_form` project. `tag` must be unique per call so emails,
 * slugs and project keys do not collide when several tests run.
 */
export async function provisionFormsProject(
	request: APIRequestContext,
	tag: string
): Promise<FormsWorld> {
	const admin = await instanceAdmin(request, tag);
	const owner = {
		email: `uf-owner-${tag}@e2e.sylvode.test`,
		password: `UfOwner-${tag}-1!`
	};
	await unwrap(
		await request.post('/api/v1/auth/register', {
			headers: { Authorization: `Bearer ${admin.tokens.access_token}` },
			data: { ...owner, name: 'Forms Owner' }
		})
	);
	const ownerLogin = await login(request, owner);
	const auth = { Authorization: `Bearer ${ownerLogin.tokens.access_token}` };
	const workspace = await unwrap<{ id: string }>(
		await request.post('/api/v1/workspaces', {
			headers: auth,
			data: { slug: `uf-${tag}`, name: `Forms ${tag}` }
		})
	);
	const projectKey = `UF${tag.replace(/[^a-z0-9]/gi, '').slice(-8).toUpperCase()}`;
	const project = await unwrap<{ id: string }>(
		await request.post(`/api/v1/workspaces/${workspace.id}/projects`, {
			headers: auth,
			data: {
				name: `Forms project ${tag}`,
				key: projectKey,
				type_key: 'custom_form'
			}
		})
	);
	return { owner: ownerLogin, auth, workspaceId: workspace.id, projectId: project.id };
}

export async function createForm(
	request: APIRequestContext,
	world: FormsWorld,
	body: Record<string, unknown>
): Promise<UniversalForm> {
	return unwrap<UniversalForm>(
		await request.post(`/api/v1/projects/${world.projectId}/forms`, {
			headers: world.auth,
			data: body
		})
	);
}

export async function signIn(page: Page, session: LoginData): Promise<void> {
	await page.addInitScript(
		({ accessToken, refreshToken, authUser }) => {
			localStorage.setItem('auth_token', accessToken);
			localStorage.setItem('refresh_token', refreshToken);
			localStorage.setItem('auth_user', JSON.stringify(authUser));
			localStorage.setItem('locale', 'zh');
		},
		{
			accessToken: session.tokens.access_token,
			refreshToken: session.tokens.refresh_token,
			authUser: session.user
		}
	);
}

export function formsPath(world: FormsWorld, formId: string): string {
	return `/workspace/${world.workspaceId}/projects/${world.projectId}/forms?form=${formId}`;
}

export type FormConfigMode = 'design' | 'layout' | 'permissions' | 'importExport';

const MODE_TAB_LABELS: Record<FormConfigMode, string> = {
	design: '字段设计',
	layout: '详情布局',
	permissions: '权限',
	importExport: '导入导出'
};

/**
 * Opens a form configuration mode from either the data-list toolbar's "表单设置" dropdown
 * (`[data-form-settings-trigger]`) or the config workbench tabs (`FormWorkflowTabs`).
 */
export async function openFormMode(page: Page, mode: FormConfigMode): Promise<void> {
	const trigger = page.locator('[data-form-settings-trigger]');
	await expect(
		page.locator('[data-form-settings-trigger], [data-form-config-workbench]').first()
	).toBeVisible();
	if (await trigger.isVisible()) {
		await trigger.click();
		await page.locator(`[data-form-settings-mode="${mode}"]`).click();
		return;
	}
	await page.getByRole('button', { name: MODE_TAB_LABELS[mode] }).click();
}
