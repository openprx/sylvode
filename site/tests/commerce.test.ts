import { expect, test } from "bun:test";
import { actions, changeFilter, fieldText, writeValue } from "../src/lib/fields/commerce";
import { inputKind, isBlockedType } from "../src/lib/fields/types";

test("field renderers show scoped labels and scalar outputs and keep server outputs read only", () => {
  expect(fieldText("relation", [{ id: "one", title: "First" }, { id: "two" }])).toBe("First, two");
  expect(fieldText("owner", { kind: "site_visitor", id: "owner" })).toBe("owner");
  expect(fieldText("amount", { decimal: "0.004", currency: "USD" })).toBe("0.004 USD");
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
  expect(actions(undefined)).toEqual({ transitions: [], payments: [], edit: false, remove: false });
  const record = {
    id: "order",
    values: {},
    created_at: "",
    updated_at: "",
    capabilities: { transitions: ["ship"], payment_fields: ["charge"], update: true },
  };
  expect(actions(record)).toEqual({
    transitions: ["ship"],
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
