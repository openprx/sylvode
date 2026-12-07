import { mkdirSync } from "node:fs";
import { expect, test, type Page, type TestInfo } from "@playwright/test";
import {
  createForm,
  formField,
  formsPath as formsUrl,
  openFormMode,
  provisionFormsProject,
  runToken,
  schemaV2,
  signIn,
  type FormsWorld,
} from "./universal-forms-support";

/**
 * CI-verified only. Needs the Web E2E stack. Each test builds its own workspace,
 * custom_form project and a schema v2 form named "Code Task".
 */

const artifactDir =
  "test-results/artifacts/universal-forms-interaction-ia";

let world: FormsWorld;
let codeTaskFormId: string;

function formsPath() {
  return formsUrl(world, codeTaskFormId);
}

function artifactPath(name: string) {
  mkdirSync(artifactDir, { recursive: true });
  return `${artifactDir}/${name}.png`;
}

async function attachScreenshot(page: Page, testInfo: TestInfo, name: string) {
  const path = artifactPath(name);
  await page.screenshot({ path, fullPage: true });
  await testInfo.attach(name, { path, contentType: "image/png" });
}

async function pageHasNoDocumentHorizontalOverflow(page: Page) {
  return page.evaluate(() => {
    const root = document.documentElement;
    const body = document.body;
    return (
      root.scrollWidth <= window.innerWidth + 1 &&
      body.scrollWidth <= window.innerWidth + 1
    );
  });
}

test.describe("Universal forms / interaction IA", () => {
  test.beforeEach(async ({ page, request }) => {
    const tag = runToken("ia");
    world = await provisionFormsProject(request, tag);
    const form = await createForm(request, world, {
      key: "code_task",
      name: "Code Task",
      description: "Interaction IA fixture",
      title_template: "{title}",
      schema: schemaV2([
        formField("fld_title", "title", "Title", "text", { required: true }),
        formField("fld_repository", "repository", "Repository", "text"),
        formField("fld_ci_status", "ci_status", "CI status", "single_select", {
          options: ["open", "closed"],
        }),
      ]),
    });
    codeTaskFormId = form.id;
    await signIn(page, world.owner);
    await page.goto(formsPath());
    await expect(page.locator("[data-form-data-list-toolbar]")).toBeVisible();
    await expect(page.locator("#form-switcher")).toHaveValue(codeTaskFormId);
  });

  test("selected form opens as a record list with drawer data entry", async ({
    page,
  }, testInfo) => {
    await expect(page.locator("[data-form-data-list-toolbar]")).toBeVisible();
    await expect(page.locator("[data-record-list-panel]")).toBeVisible();
    await expect(
      page.getByRole("heading", { name: "数据表：Code Task" }),
    ).toHaveCount(0);
    await expect(page.getByText("筛选字段")).toHaveCount(0);
    await expect(page.locator("[data-record-editor-drawer]")).toHaveCount(0);
    await expect(page.locator('[data-form-mode="field-design"]')).toHaveCount(
      0,
    );

    await page
      .locator("[data-form-data-list-toolbar]")
      .getByRole("button", { name: "新增", exact: true })
      .click();
    const drawer = page.locator("[data-record-editor-drawer]");
    await expect(drawer).toBeVisible();
    await expect(drawer.getByRole("heading", { name: "新建记录" })).toBeVisible();
    await drawer.getByRole("button", { name: "取消" }).click();
    await expect(drawer).toHaveCount(0);

    await openFormMode(page, "design");
    await expect(page.locator("[data-form-config-workbench]")).toBeVisible();
    await expect(page.getByRole("button", { name: "录入数据" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "记录详情" })).toHaveCount(0);
    await expect(page.locator("[data-form-data-list-toolbar]")).toHaveCount(0);
    await expect(page.locator("[data-record-editor-drawer]")).toHaveCount(0);

    await attachScreenshot(page, testInfo, "record-list-drawer-config-split");
  });

  test("field design is isolated from detail layout and permission editing", async ({
    page,
  }, testInfo) => {
    // Exercise the three-column desktop workbench with room for the current shell sidebar.
    await page.setViewportSize({ width: 1440, height: 900 });
    await openFormMode(page, "design");

    const workbench = page.locator('[data-form-mode="field-design"]');
    await expect(workbench).toBeVisible();
    await expect(workbench.locator("[data-field-designer-canvas]")).toBeVisible();
    await expect(
      page.getByText("这里只修改 Code Task 的字段结构"),
    ).toBeVisible();
    await expect(page.getByRole("heading", { name: "字段库" })).toBeVisible();
    await expect(page.getByRole("button", { name: "保存设计" })).toBeVisible();
    await expect(workbench.locator("[data-detail-header-builder]")).toHaveCount(
      0,
    );
    await expect(
      workbench.locator("[data-detail-layout-section-builder]"),
    ).toHaveCount(0);
    await expect(
      workbench.locator('[data-form-mode="permissions"]'),
    ).toHaveCount(0);
    await expect(page.getByRole("button", { name: "保存头部" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "保存权限" })).toHaveCount(0);
    const layout = await page.evaluate(() => {
      const library = document
        .querySelector('[data-form-mode="field-design"] [data-mobile-field-library-drawer]')
        ?.getBoundingClientRect();
      const canvas = document
        .querySelector('[data-form-mode="field-design"] [data-field-designer-canvas]')
        ?.getBoundingClientRect();
      const inspector = document
        .querySelector('[data-form-mode="field-design"] [data-mobile-field-inspector-drawer]')
        ?.getBoundingClientRect();
      return {
        topDelta:
          library && canvas && inspector
            ? Math.max(
                Math.abs(library.top - canvas.top),
                Math.abs(inspector.top - canvas.top),
              )
            : 999,
        ordered:
          library && canvas && inspector
            ? library.left < canvas.left && canvas.left < inspector.left
            : false,
        canvasWidth: canvas?.width ?? 0,
      };
    });
    expect(layout.topDelta).toBeLessThanOrEqual(1);
    expect(layout.ordered).toBe(true);
    expect(layout.canvasWidth).toBeGreaterThan(360);
    await expect(await pageHasNoDocumentHorizontalOverflow(page)).toBe(true);
    const buttonAudit = await page.evaluate(() => {
      const workbench = document.querySelector('[data-form-mode="field-design"]');
      if (!workbench) return { small: ['missing workbench'], libraryRows: 0, rowActions: 0 };
      const visibleButtons = [...workbench.querySelectorAll('button')].filter((button) => {
        const rect = button.getBoundingClientRect();
        const style = window.getComputedStyle(button);
        return rect.width > 0 && rect.height > 0 && style.visibility !== 'hidden';
      });
      const small = visibleButtons
        .map((button) => {
          const rect = button.getBoundingClientRect();
          return {
            label: button.getAttribute('aria-label') || button.textContent?.trim() || button.outerHTML,
            width: Math.round(rect.width),
            height: Math.round(rect.height),
            // The shared Button explicitly supports 24px dense-row actions.
            minimumHeight: button.matches('[data-ui="button"].size-sm') ? 24 : 28,
          };
        })
        .filter((button) => button.width < 28 || button.height < button.minimumHeight)
        .map((button) => `${button.label}:${button.width}x${button.height}`);
      return {
        small,
        libraryRows: workbench.querySelectorAll('[data-field-library-type]').length,
        rowActions: [
          ...workbench.querySelectorAll(
            "[data-designer-field-move-up], [data-designer-field-move-down]",
          ),
        ].filter((button) => {
          const rect = button.getBoundingClientRect();
          return rect.width >= 32 && rect.height >= 32;
        }).length,
      };
    });
    expect(buttonAudit.small).toEqual([]);
    expect(buttonAudit.libraryRows).toBeGreaterThan(0);
    expect(buttonAudit.rowActions).toBeGreaterThan(0);

    await attachScreenshot(page, testInfo, "field-design-isolated-desktop");
  });

  test("field inspector keeps advanced properties collapsed until requested", async ({
    page,
  }, testInfo) => {
    await openFormMode(page, "design");

    const workbench = page.locator('[data-form-mode="field-design"]');
    await expect(workbench).toBeVisible();
    await expect(workbench.getByText("字段名称")).toBeVisible();
    await expect(
      workbench.locator("[data-field-inspector-advanced-key]"),
    ).toBeVisible();
    await expect(workbench.getByText("字段标识")).toBeHidden();
    await workbench
      .locator("[data-field-inspector-advanced-key] summary")
      .click();
    await expect(workbench.getByText("字段标识")).toBeVisible();
    await expect(
      workbench.locator('[data-field-inspector-section="input-behavior"]'),
    ).toBeVisible();
    await expect(
      workbench.locator('[data-field-inspector-section="validation"]'),
    ).toBeVisible();
    await expect(workbench.getByText("占位提示")).toBeHidden();
    await expect(
      workbench.locator('[data-field-inspector-section="validation"]'),
    ).not.toHaveAttribute("open", "");
    await expect(
      workbench.getByText("正则格式", { exact: true }),
    ).toBeHidden();
    await expect(
      workbench.locator('[data-field-safety="selected"]'),
    ).toBeVisible();

    await attachScreenshot(
      page,
      testInfo,
      "field-inspector-progressive-disclosure-desktop",
    );
  });

  test("detail layout is a separate mode with its own builders", async ({
    page,
  }, testInfo) => {
    await openFormMode(page, "layout");

    const workbench = page.locator('[data-form-mode="detail-layout"]');
    await expect(workbench).toBeVisible();
    await expect(
      page.getByText("这里配置 Code Task 的记录详情页头部"),
    ).toBeVisible();
    await expect(
      workbench.locator("[data-detail-header-builder]"),
    ).toBeVisible();
    await expect(
      workbench.locator("[data-detail-highlights-builder]"),
    ).toBeHidden();
    await expect(
      workbench.locator("[data-detail-layout-section-builder]"),
    ).toBeHidden();
    await page.getByRole("button", { name: "详情高亮" }).click();
    await expect(
      workbench.locator("[data-detail-highlights-builder]"),
    ).toBeVisible();
    await page.getByRole("button", { name: "详情分区" }).click();
    await expect(
      workbench.locator("[data-detail-layout-section-builder]"),
    ).toBeVisible();
    await page.getByRole("button", { name: "详情页头部" }).click();
    await expect(page.getByRole("heading", { name: "字段库" })).toHaveCount(0);
    await expect(page.getByRole("button", { name: "保存设计" })).toHaveCount(0);

    await attachScreenshot(page, testInfo, "detail-layout-desktop");
  });

  test("permissions has a dedicated mode instead of living under automation", async ({
    page,
  }, testInfo) => {
    await openFormMode(page, "permissions");

    const workbench = page.locator('[data-form-mode="permissions"]');
    await expect(workbench).toBeVisible();
    await expect(
      page.getByText("这里配置 Code Task 的成员动作、记录范围和字段读写策略"),
    ).toBeVisible();
    await expect(page.getByRole("heading", { name: "权限" })).toBeVisible();
    await expect(page.getByRole("button", { name: "保存权限" })).toBeVisible();
    await expect(page.locator("[data-permission-state-summary]")).toHaveCount(
      0,
    );
    await expect(page.locator('[data-form-mode="automation"]')).toHaveCount(0);

    await attachScreenshot(page, testInfo, "permissions-mode-desktop");
  });

  test("import export has a dedicated mode outside the data-entry first screen", async ({
    page,
  }, testInfo) => {
    await openFormMode(page, "importExport");

    const workbench = page.locator('[data-form-mode="import-export"]');
    await expect(workbench).toBeVisible();
    await expect(page.getByText("这里处理 Code Task 的记录导入")).toBeVisible();
    await expect(
      workbench.locator("[data-import-open-wizard]"),
    ).toBeVisible();
    await expect(
      workbench.locator("[data-import-template-export]"),
    ).toBeVisible();
    await expect(
      workbench.locator("[data-export-download-action]"),
    ).toBeVisible();
    await expect(page.getByRole("heading", { name: "新建记录" })).toHaveCount(
      0,
    );

    await attachScreenshot(page, testInfo, "import-export-mode-desktop");
  });

  test("expanded data-entry view tools keep advanced view parameters disclosed on demand", async ({
    page,
  }, testInfo) => {
    await expect(page.locator("[data-view-switcher]")).toContainText("全部记录");
    await page.locator("[data-view-menu-button]").click();
    await page.getByRole("menuitem", { name: "布局设置…" }).click();

    const sheet = page.locator("[data-layout-settings-sheet]");
    await expect(sheet).toBeVisible();
    await expect(sheet.locator("[data-view-columns-disclosure]")).toBeVisible();
    await expect(page.getByText("视图标识")).toBeHidden();
    await expect(sheet.locator("[data-view-columns-disclosure]")).toContainText(
      "显示列",
    );
    // The sheet is non-modal: the record list stays visible and usable beside it.
    await expect(page.locator("[data-record-list-panel]")).toBeVisible();
    await expect(sheet.locator("[disabled][data-pivot-swap-axes]")).toHaveCount(0);

    await attachScreenshot(
      page,
      testInfo,
      "view-tools-disclosed-on-demand-desktop",
    );
  });

  test("import records uses a source mapping preview commit wizard", async ({
    page,
  }, testInfo) => {
    await openFormMode(page, "importExport");
    await page.locator("[data-import-open-wizard]").click();

    const wizard = page.locator("[data-import-wizard]");
    await expect(wizard).toBeVisible();
    await expect(wizard).toHaveAttribute("data-import-wizard-step", "source");
    await expect(page.locator('[data-import-step="source"]')).toHaveAttribute(
      "data-import-step-active",
      "true",
    );
    await expect(
      page.locator('[data-import-wizard-panel="source"]'),
    ).toBeVisible();
    await expect(
      page.locator('[data-import-wizard-panel="mapping"]'),
    ).toHaveCount(0);
    await attachScreenshot(page, testInfo, "import-wizard-source-desktop");

    await page.locator("[data-import-paste-disclosure] summary").click();
    await page
      .locator("#form-import-text")
      .fill("Title,Repository,CI status\nqa-wizard,repo,open\n");
    await page.getByRole("button", { name: "下一步" }).click();
    await expect(wizard).toHaveAttribute("data-import-wizard-step", "mapping");
    await expect(page.locator('[data-import-step="mapping"]')).toHaveAttribute(
      "data-import-step-active",
      "true",
    );
    await expect(page.locator("[data-import-mapping-wizard]")).toBeVisible();
    await expect(
      page.locator('[data-import-wizard-panel="source"]'),
    ).toHaveCount(0);
    await expect(
      page.locator('[data-import-wizard-panel="preview"]'),
    ).toHaveCount(0);
    await attachScreenshot(page, testInfo, "import-wizard-mapping-desktop");
  });

  test("mobile field design uses drawers for the field library and inspector", async ({
    page,
  }, testInfo) => {
    await page.setViewportSize({ width: 390, height: 844 });
    await page.goto(formsPath());
    await openFormMode(page, "design");

    const workbench = page.locator('[data-form-mode="field-design"]');
    await expect(workbench).toBeVisible();
    await expect(
      workbench.locator("[data-mobile-field-design-toolbar]"),
    ).toBeVisible();
    await expect(
      workbench.locator('[data-mobile-field-library-drawer="closed"]'),
    ).toBeHidden();
    await expect(
      workbench.locator('[data-mobile-field-inspector-drawer="closed"]'),
    ).toBeHidden();
    await expect(workbench.locator("[data-detail-header-builder]")).toHaveCount(
      0,
    );
    await expect(await pageHasNoDocumentHorizontalOverflow(page)).toBe(true);

    await attachScreenshot(page, testInfo, "field-design-mobile");

    await page.getByRole("button", { name: "字段库" }).click();
    await expect(
      workbench.locator('[data-mobile-field-library-drawer="open"]'),
    ).toBeVisible();
    await expect(page.getByRole("heading", { name: "字段库" })).toBeVisible();
    await expect(await pageHasNoDocumentHorizontalOverflow(page)).toBe(true);
    await attachScreenshot(page, testInfo, "field-design-mobile-library-drawer");
    await workbench
      .locator('[data-mobile-field-library-drawer="open"]')
      .getByRole("button", { name: "关闭", exact: true })
      .click();

    await page.getByRole("button", { name: "属性" }).click();
    await expect(
      workbench.locator('[data-mobile-field-inspector-drawer="open"]'),
    ).toBeVisible();
    await expect(workbench.getByText("字段名称")).toBeVisible();
    await expect(await pageHasNoDocumentHorizontalOverflow(page)).toBe(true);
    await attachScreenshot(
      page,
      testInfo,
      "field-design-mobile-inspector-drawer",
    );
  });
});

test.describe("Universal forms / project type entry", () => {
  test("opens custom form projects directly on the form list", async ({
    page,
  }, testInfo) => {
    const tag = runToken("ent");
    const entry = await provisionFormsProject(page.request, tag);
    await signIn(page, entry.owner);
    const suffix = tag.replace(/[^a-z0-9]/gi, "").slice(-7);
    const projectName = `表单入口回归 ${suffix}`;
    const createResponse = await page.request.post(
      `/api/v1/workspaces/${entry.workspaceId}/projects`,
      {
        headers: entry.auth,
        data: {
          name: projectName,
          key: `F${suffix.toUpperCase()}`,
          description: "临时验证表单项目入口不会混入项目管理。",
          type_key: "custom_form",
        },
      },
    );
    expect(createResponse.ok()).toBe(true);
    const createBody = await createResponse.json();
    expect(createBody.code).toBe(0);
    const project = createBody.data as { id: string; name: string };
    const formName = `入口数据表 ${suffix}`;
    const formResponse = await page.request.post(
      `/api/v1/projects/${project.id}/forms`,
      {
        headers: entry.auth,
        data: {
          key: `entry_${suffix}`,
          name: formName,
          description: "临时验证表单项目默认展示表单列表。",
          title_template: "{title}",
          schema: schemaV2([
            formField("fld_title", "title", "标题", "text", { required: true }),
          ]),
        },
      },
    );
    expect(formResponse.ok()).toBe(true);
    const formBody = await formResponse.json();
    expect(formBody.code).toBe(0);

    try {
      await page.goto(`/workspace`);
      await page.getByRole("button", { name: new RegExp(project.name) }).click();
      await expect(page).toHaveURL(
        new RegExp(`/workspace/${entry.workspaceId}/projects/${project.id}/forms$`),
      );
      await expect(page.getByRole("heading", { name: "万能表单" })).toBeVisible();
      await expect(page.getByRole("heading", { name: "表单列表" })).toBeVisible();
      await expect(page.locator("[data-form-list-home]")).toBeVisible();
      await expect(
        page.getByRole("heading", { name: `数据表：${formName}` }),
      ).toHaveCount(0);
      await expect(page.getByRole("button", { name: "新建表单" })).toBeVisible();
      await expect(
        page.getByRole("heading", { name: "项目管理" }),
      ).toHaveCount(0);

      await attachScreenshot(page, testInfo, "custom-form-project-entry");

      await page.getByRole("button", { name: new RegExp(formName) }).click();
      await expect(page).toHaveURL(
        new RegExp(`/workspace/${entry.workspaceId}/projects/${project.id}/forms\\?form=`),
      );
      await expect(
        page.locator("[data-form-data-list-toolbar]"),
      ).toBeVisible();
      await expect(page.locator("#form-switcher")).toHaveValue(formBody.data.id);

      await page.goto(`/workspace/${entry.workspaceId}/projects/${project.id}`);
      await expect(page).toHaveURL(
        new RegExp(`/workspace/${entry.workspaceId}/projects/${project.id}/forms$`),
      );
      await expect(page.getByRole("heading", { name: "万能表单" })).toBeVisible();
      await expect(page.getByRole("heading", { name: "表单列表" })).toBeVisible();
      await expect(
        page.getByRole("heading", { name: "项目管理" }),
      ).toHaveCount(0);
    } finally {
      await page.request.delete(`/api/v1/projects/${project.id}`, {
        headers: entry.auth,
      });
    }
  });
});
