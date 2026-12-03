import { expect, test } from "bun:test";
import { actions, changeFilter, fieldText, writeValue } from "../src/lib/fields/commerce";
import { inputKind, isBlockedType } from "../src/lib/fields/types";
import {
  bindingLabel,
  humanizeKey,
  paymentStatusLabel,
  statusBadgeTone,
  statusLabel,
  transitionLabel,
} from "../src/lib/i18n";
import { resolveRef } from "../src/lib/layout/refs";
import { LayoutRuntime } from "../src/lib/layout/runtime";
import type { SiteClient } from "../src/lib/site/client";

test("field renderers show scoped labels and scalar outputs and keep server outputs read only", () => {
  expect(fieldText("relation", [{ id: "one", title: "First" }, { id: "two" }])).toBe("First, two");
  expect(fieldText("owner", { kind: "site_visitor", id: "owner" })).toBe("owner");
  expect(fieldText("amount", { decimal: "0.004", currency: "USD" })).toBe("$0.004");
  expect(fieldText("amount", { decimal: "39.00", currency: "CNY" })).toBe("¥39.00");
  expect(fieldText("amount", { decimal: "10.00", currency: "CHF" })).toBe("10.00 CHF");
  expect(fieldText("lookup", { decimal: "12.50" })).toBe("12.50");
  for (const type of ["lookup", "formula", "computed", "owner", "reverse", "image", "payment"]) {
    expect(isBlockedType(type)).toBe(false);
    expect(inputKind(type)).toBeNull();
  }
});
test("edits apply link deltas relative to visible old members; create uses ids", () => {
  const f = { key: "links", label: "Links", type: "relation", cardinality: "many" } as const;
  const old = [{ id: "a" }, { id: "b" }];
  const price = { key: "price", label: "Price", type: "number" };
  expect(JSON.stringify({ price: writeValue(price, undefined, "2", true) })).toBe('{"price":null}');
  expect(JSON.stringify({ price: writeValue(price, undefined, undefined, false) })).toBe("{}");
  expect(writeValue(f, ["b", "c"], old, true)).toEqual({ add: ["c"], remove: ["a"] });
  expect(writeValue(f, ["b", "c"], undefined, false)).toEqual(["b", "c"]);
  expect(writeValue({ ...f, cardinality: "one" }, null, old, true)).toBeNull();
});
test("action controls follow record capabilities", () => {
  expect(actions(undefined)).toEqual({
    transitions: [],
    transitionRequires: {},
    payments: [],
    edit: false,
    remove: false,
  });
  const record = {
    id: "order",
    values: {},
    created_at: "",
    updated_at: "",
    capabilities: {
      transitions: ["ship"],
      transition_requires: { ship: ["tracking_no"] },
      payment_fields: ["charge"],
      update: true,
    },
  };
  expect(actions(record)).toEqual({
    transitions: ["ship"],
    transitionRequires: { ship: ["tracking_no"] },
    payments: ["charge"],
    edit: true,
    remove: false,
  });
});

test("clearing a relation facet preserves independent date, price and boolean filters", () => {
  const facets = changeFilter({}, "filter", "category", "fruit");
  const min = changeFilter(facets, "min", "price", "1.05");
  const max = changeFilter(min, "max", "posted", "2026-11-30");
  const stock = changeFilter(max, "filter", "sold", false);
  expect(changeFilter(stock, "filter", "category", null)).toEqual({
    min: { price: "1.05" },
    max: { posted: "2026-11-30" },
    filter: { sold: "false" },
  });
  expect(facets).toEqual({ filter: { category: "fruit" } });
});

test("layout row_click passes $row scope into navigate actions", async () => {
  const navigated: string[] = [];
  const runtime = new LayoutRuntime(
    {
      schema: "sv.layout.v1",
      key: "catalog",
      actions: {
        open_row: { kind: "navigate", to: { route: "/records/products/$row.id" } },
      },
      root: { type: "text" },
    },
    {},
    {
      client: {} as SiteClient,
      manifest: {
        site: { slug: "shop", title: "Shop" },
        operator: null,
        pages: [],
        bindings: [],
      },
      viewer: { id: "", role: "site_visitor", locale: "en", theme: "light" },
      navigate: (path) => navigated.push(path),
      confirm: async () => true,
      notify: () => {},
    },
  );
  expect(
    resolveRef("$row.values.sku", {
      params: {},
      data: {},
      slot: {},
      viewer: {},
      actions: {},
      row: { id: "rec-42", values: { sku: "SKU-1" } },
    }),
  ).toBe("SKU-1");

  const ok = await runtime.run("open_row", { row: { id: "rec-42", title: "Widget" } });
  expect(ok).toBe(true);
  expect(navigated).toEqual(["/records/products/rec-42"]);
});

test("i18n helpers localize bindings, transitions, and payment statuses", () => {
  expect(
    bindingLabel(
      {
        key: "orders",
        title: "Store Orders",
        visitor: { read_fields: [], submit_fields: [] },
        operator: null,
      },
      "orders",
      "en",
    ),
  ).toBe("Store Orders");
  expect(bindingLabel(undefined, "orders", "zh")).toBe("订单");
  expect(bindingLabel(undefined, "custom_items", "en")).toBe("Custom Items");
  expect(transitionLabel("ship", "zh")).toBe("发货");
  expect(transitionLabel("cancel", "en")).toBe("Cancel");
  expect(transitionLabel("mark_verified", "en")).toBe("Mark Verified");
  expect(paymentStatusLabel("pending", "zh")).toBe("待支付");
  expect(humanizeKey("tracking_no")).toBe("Tracking No");
});

test("semantic status badges map tones and localized labels", () => {
  expect(statusBadgeTone("pending")).toBe("warning");
  expect(statusBadgeTone("paid")).toBe("success");
  expect(statusBadgeTone("shipped")).toBe("info");
  expect(statusBadgeTone("delivered")).toBe("success");
  expect(statusBadgeTone("cancelled")).toBe("danger");
  expect(statusBadgeTone("unknown_custom_value")).toBeNull();
  expect(statusLabel("shipped", "en")).toBe("Shipped");
  expect(statusLabel("shipped", "zh")).toBe("已发货");
  expect(statusLabel("delivered", "zh")).toBe("已送达");
});
