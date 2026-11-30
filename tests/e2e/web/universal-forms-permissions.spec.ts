import { expect, test, type APIRequestContext } from "@playwright/test";
import {
  createForm,
  formField,
  formsPath,
  provisionFormsProject,
  runToken,
  schemaV2,
  signIn,
  type FormsWorld,
  type UniversalForm,
} from "./universal-forms-support";

/**
 * CI-verified only. Needs the Web E2E stack. The owner and the form are created per run;
 * the schema is sv.form.schema.v2.
 */

type FormPermissions = {
  policies: Array<{
    subject_type: string;
    subject_id: string;
    policy: {
      record_scope?: string;
      fields?: Record<string, { read?: boolean; write?: boolean }>;
    };
  }>;
};

async function createTemporaryForm(
  request: APIRequestContext,
  world: FormsWorld,
  suffix: string,
): Promise<UniversalForm> {
  return createForm(request, world, {
    key: `qa_perm_${suffix}`,
    name: `QA Permissions ${suffix}`,
    description: "Temporary Playwright form for permissions coverage",
    title_template: "{title}",
    schema: schemaV2([
      formField("fld_title", "title", "Title", "text", { required: true }),
      formField("fld_secret", "secret", "Secret", "text", { required: false }),
      // Owned record scope needs an owner field (commerce B2, `owner_field_required`).
      formField("fld_owner", "owner", "Owner", "owner", {
        owner_can: { read: true },
      }),
    ]),
  });
}

test.describe("Universal forms / permissions", () => {
  test("saves member record scope and field read/write policy on a temporary form", async ({
    page,
  }, testInfo) => {
    const suffix = runToken("prm");
    const world = await provisionFormsProject(page.request, suffix);
    await signIn(page, world.owner);
    const form = await createTemporaryForm(page.request, world, suffix);

    try {
      await page.goto(formsPath(world, form.id));
      await expect(
        page.getByRole("heading", { name: "记录列表" }),
      ).toBeVisible();
      await expect(page.locator("#form-switcher")).toHaveValue(form.id);

      await page.getByRole("button", { name: "权限" }).click();
      await expect(
        page.getByText(
          `这里配置 ${form.name} 的成员动作、记录范围和字段读写策略`,
        ),
      ).toBeVisible();
      await expect(page.getByRole("heading", { name: "权限" })).toBeVisible();
      await expect(
        page.locator('[data-form-mode="permissions"]'),
      ).toBeVisible();
      await expect(page.locator("[data-permission-state-summary]")).toHaveCount(
        0,
      );

      await page
        .getByRole("combobox", { name: "记录范围" })
        .selectOption("owned");
      await page.locator('[data-field-read-permission="secret"]').uncheck();
      await expect(
        page.locator('[data-field-read-permission="secret"]'),
      ).not.toBeChecked();
      await expect(
        page.locator('[data-field-write-permission="secret"]'),
      ).not.toBeChecked();
      await expect(
        page.locator("[data-permission-effect-hidden-fields]"),
      ).toHaveAttribute("data-permission-effect-hidden-fields", "Secret");
      await expect(
        page.locator("[data-field-read-denied-count]"),
      ).toHaveAttribute("data-field-read-denied-count", "1");
      await expect(
        page.locator("[data-field-write-denied-count]"),
      ).toHaveAttribute("data-field-write-denied-count", "1");

      await page.getByRole("button", { name: "保存权限" }).click();
      await expect(
        page
          .getByRole("region", { name: "通知", exact: true })
          .locator("[data-toast]")
          .getByText("权限已保存", { exact: true }),
      ).toBeVisible();

      const permissionsResponse = await page.request.get(
        `/api/v1/forms/${form.id}/permissions`,
        {
          headers: world.auth,
        },
      );
      expect(permissionsResponse.ok()).toBe(true);
      const permissionsBody = await permissionsResponse.json();
      expect(permissionsBody.code).toBe(0);
      const permissions = permissionsBody.data as FormPermissions;
      const memberPolicy = permissions.policies.find(
        (policy) =>
          policy.subject_type === "role" && policy.subject_id === "member",
      );
      expect(memberPolicy).toBeTruthy();
      expect(memberPolicy?.policy.record_scope).toBe("owned");
      expect(memberPolicy?.policy.fields?.secret).toEqual({
        read: false,
        write: false,
      });

      await page.getByRole("button", { name: "字段设计" }).click();
      await expect(
        page.locator('[data-designer-field-permission-hidden="secret"]'),
      ).toBeVisible();
      await expect(
        page.locator('[data-designer-field-permission-locked="secret"]'),
      ).toBeVisible();

      await page.screenshot({
        path: "test-results/artifacts/universal-forms-permissions/permissions-saved-desktop.png",
        fullPage: true,
      });
      await testInfo.attach("permissions-saved-desktop", {
        path: "test-results/artifacts/universal-forms-permissions/permissions-saved-desktop.png",
        contentType: "image/png",
      });
    } finally {
      await page.request.delete(`/api/v1/forms/${form.id}`, {
        headers: world.auth,
      });
    }
  });
});
