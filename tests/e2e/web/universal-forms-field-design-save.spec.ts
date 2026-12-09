import { expect, test, type APIRequestContext } from '@playwright/test';
import {
	createForm,
	formField,
	formsPath,
	openFormMode,
	provisionFormsProject,
	runToken,
	schemaV2,
	signIn,
	type FormsWorld,
	type UniversalForm
} from './universal-forms-support';

/**
 * CI-verified only. Needs the Web E2E stack. The owner and the form are created per run;
 * the schema is sv.form.schema.v2.
 */

async function createTemporaryForm(
	request: APIRequestContext,
	world: FormsWorld,
	suffix: string
): Promise<UniversalForm> {
	return createForm(request, world, {
		key: `qa_design_${suffix}`,
		name: `QA Design ${suffix}`,
		description: 'Temporary Playwright form for field designer save coverage',
		title_template: '{title}',
		schema: schemaV2([formField('fld_title', 'title', 'Title', 'text', { required: true })])
	});
}

test.describe('Universal forms / field design save', () => {
	test('adds a field in the designer, saves it, and archives the temporary form', async ({
		page
	}, testInfo) => {
		const suffix = runToken('dsn');
		const world = await provisionFormsProject(page.request, suffix);
		await signIn(page, world.owner);
		const form = await createTemporaryForm(page.request, world, suffix);
		const fieldKey = `qa_notes_${suffix}`;
		const fieldLabel = `QA Notes ${suffix}`;
		let cleanupNeeded = true;

		try {
			await page.goto(formsPath(world, form.id));
			await expect(page.locator('[data-form-data-list-toolbar]')).toBeVisible();
			await expect(page.locator('[data-record-list-panel]')).toBeVisible();
			await expect(page.locator('#form-switcher')).toHaveValue(form.id);

			await openFormMode(page, 'design');
			await expect(page.getByText(`这里只修改 ${form.name} 的字段结构`)).toBeVisible();
			await expect(page.getByRole('heading', { name: '字段库' })).toBeVisible();

			await page.locator('[data-field-library-type="textarea"]').click();
			const newField = page.locator('[data-designer-field-type="textarea"]').last();
			await expect(newField).toBeVisible();
			await expect(newField).toContainText('textarea_2');

			await page.getByLabel('字段名称').fill(fieldLabel);
			await page.locator('[data-field-inspector-advanced-key] summary').click();
			await page.getByLabel('字段标识').fill(fieldKey);
			const saveState = page.locator('[data-form-mode="field-design"] [data-designer-save-state]');
			await expect(saveState).toHaveAttribute('data-designer-save-state', 'unsaved');
			await page.getByRole('button', { name: '保存设计' }).click();
			await expect(
				page
					.getByRole('region', { name: '通知', exact: true })
					.locator('[data-toast]')
					.getByText('表单设计已保存', { exact: true })
			).toBeVisible();
			await expect(saveState).toHaveAttribute('data-designer-save-state', 'saved');
			await expect(page.locator(`[data-designer-field-key="${fieldKey}"]`)).toContainText(fieldLabel);

			const formResponse = await page.request.get(`/api/v1/forms/${form.id}`, {
				headers: world.auth
			});
			expect(formResponse.ok()).toBe(true);
			const formBody = await formResponse.json();
			expect(formBody.code).toBe(0);
			const updatedForm = formBody.data as UniversalForm;
			expect(updatedForm.schema_version).toBeGreaterThan(form.schema_version);
			expect(updatedForm.schema.fields).toEqual(
				expect.arrayContaining([
					expect.objectContaining({
						key: fieldKey,
						label: fieldLabel,
						type: 'textarea',
						required: false
					})
				])
			);

			await page.screenshot({
				path: `test-results/artifacts/universal-forms-field-design-save/field-saved-desktop.png`,
				fullPage: true
			});
			await testInfo.attach('field-saved-desktop', {
				path: 'test-results/artifacts/universal-forms-field-design-save/field-saved-desktop.png',
				contentType: 'image/png'
			});
		} finally {
			if (cleanupNeeded) {
				await page.request.delete(`/api/v1/forms/${form.id}`, {
					headers: world.auth
				});
				cleanupNeeded = false;
			}
		}
	});
});
