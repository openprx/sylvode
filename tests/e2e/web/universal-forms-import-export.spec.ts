import { expect, test, type APIRequestContext } from '@playwright/test';
import { readFileSync } from 'node:fs';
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

type FormRecord = {
	id: string;
	title: string;
	values: Record<string, unknown>;
};

async function createTemporaryForm(
	request: APIRequestContext,
	world: FormsWorld,
	suffix: string
): Promise<UniversalForm> {
	return createForm(request, world, {
		key: `qa_import_${suffix}`,
		name: `QA Import ${suffix}`,
		description: 'Temporary Playwright form for import/export coverage',
		title_template: '{title}',
		schema: schemaV2([
			formField('fld_repo', 'repo', 'Repository', 'text', { required: true }),
			formField('fld_status', 'status', 'Status', 'single_select', {
				options: ['open', 'closed'],
				required: false
			})
		])
	});
}

test.describe('Universal forms / import export', () => {
	test('imports a CSV row through the modal and exports the current view as JSON', async ({
		page
	}, testInfo) => {
		const suffix = runToken('imp');
		const world = await provisionFormsProject(page.request, suffix);
		await signIn(page, world.owner);
		const form = await createTemporaryForm(page.request, world, suffix);
		const repo = `qa-import-${suffix}`;
		const notifications = page
			.getByRole('region', { name: '通知', exact: true })
			.locator('[data-toast]');
		let importedRecordId: string | null = null;

		try {
			await page.goto(formsPath(world, form.id));
			await expect(page.locator('[data-form-data-list-toolbar]')).toBeVisible();
			await expect(page.locator('[data-record-list-panel]')).toBeVisible();
			await expect(page.locator('#form-switcher')).toHaveValue(form.id);
			await expect(page.locator('[data-view-switcher]')).toContainText('全部记录');
			await openFormMode(page, 'importExport');
			const importExport = page.locator('[data-form-mode="import-export"]');
			await expect(importExport).toBeVisible();

			await importExport.locator('[data-import-open-wizard]').click();
			const dialog = page.getByRole('dialog', {
				name: '导入记录',
				exact: true
			});
			const wizard = dialog.locator('[data-import-wizard]');
			await expect(dialog.getByRole('heading', { name: '导入记录', exact: true })).toBeVisible();
			await expect(wizard).toHaveAttribute('data-import-wizard-step', 'source');
			await expect(wizard.locator('[data-import-wizard-panel="source"]')).toBeVisible();
			await dialog.locator('[data-import-paste-disclosure] summary').click();
			await dialog.locator('#form-import-text').fill(`Title,repo,status\n${repo},${repo},open\n`);
			await dialog.getByRole('button', { name: '下一步', exact: true }).click();
			await expect(wizard).toHaveAttribute('data-import-wizard-step', 'mapping');
			await expect(wizard.locator('[data-import-mapping-wizard]')).toBeVisible();

			await dialog.getByRole('button', { name: '预览导入', exact: true }).click();
			await expect(wizard).toHaveAttribute('data-import-wizard-step', 'preview');
			const preview = wizard.locator('[data-import-wizard-panel="preview"]');
			await expect(preview).toBeVisible();
			await expect(
				preview.getByText('总计 1 行，可导入 1 行，错误 0 行', { exact: true })
			).toBeVisible();

			await dialog.getByRole('button', { name: '提交导入', exact: true }).click();
			await expect(dialog).toBeHidden();
			// Success toasts wait until the modal closes; inspect the preview itself while open.
			await expect(notifications.getByText('导入预览已生成', { exact: true })).toBeVisible();
			await expect(notifications.getByText('已导入 1 条记录', { exact: true })).toBeVisible();
			await page.getByRole('button', { name: '返回记录列表' }).click();
			await expect(page.getByRole('row', { name: new RegExp(repo) })).toBeVisible();

			const recordsResponse = await page.request.get(
				`/api/v1/forms/${form.id}/records?per_page=20`,
				{
					headers: world.auth
				}
			);
			expect(recordsResponse.ok()).toBe(true);
			const recordsBody = await recordsResponse.json();
			expect(recordsBody.code).toBe(0);
			const importedRecord = recordsBody.data.items.find(
				(record: FormRecord) => record.values.repo === repo
			) as FormRecord | undefined;
			expect(importedRecord).toBeTruthy();
			importedRecordId = importedRecord?.id ?? null;

			await openFormMode(page, 'importExport');
			await expect(importExport).toBeVisible();
			await importExport.locator('[data-export-format-option="json"]').click();
			const exportJson = importExport.locator('[data-export-download-action]');
			await expect(exportJson).toBeEnabled();
			const [download] = await Promise.all([
				page.waitForEvent('download', { timeout: 10_000 }),
				page
					.waitForResponse(
						(response) => {
							const url = new URL(response.url());
							return (
								url.pathname === `/api/v1/forms/${form.id}/records/export` &&
								url.searchParams.get('format') === 'json'
							);
						},
						{ timeout: 10_000 }
					)
					.then(async (response) => {
						expect(response.ok(), await response.text()).toBe(true);
						const query = new URL(response.url()).searchParams;
						expect(query.has('view_id')).toBe(false);
						expect(query.get('columns')).toBe('repo,status');
						const body = await response.json();
						expect(body.code).toBe(0);
					}),
				exportJson.click()
			]);
			expect(download.suggestedFilename()).toContain(form.key);
			const downloadPath = await download.path();
			expect(downloadPath).toBeTruthy();
			const exported = JSON.parse(readFileSync(downloadPath as string, 'utf8')) as {
				rows: Array<{
					record_id: string;
					title: string;
					values: Record<string, string>;
				}>;
			};
			expect(exported.rows).toEqual(
				expect.arrayContaining([
					expect.objectContaining({
						record_id: importedRecordId,
						values: expect.objectContaining({ repo })
					})
				])
			);
			await expect(notifications.getByText('记录 JSON 已导出', { exact: true })).toBeVisible();

			await page.screenshot({
				path: 'test-results/artifacts/universal-forms-import-export/import-export-desktop.png',
				fullPage: true
			});
			await testInfo.attach('import-export-desktop', {
				path: 'test-results/artifacts/universal-forms-import-export/import-export-desktop.png',
				contentType: 'image/png'
			});
		} finally {
			if (importedRecordId) {
				await page.request.delete(`/api/v1/form-records/${importedRecordId}`, {
					headers: world.auth
				});
			}
			await page.request.delete(`/api/v1/forms/${form.id}`, {
				headers: world.auth
			});
		}
	});
});
