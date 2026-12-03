const TEXT = new Set(["text", "phone", "email"]);
const AREA = new Set(["textarea", "rich_text"]);
const NUMERIC = new Set(["number", "integer", "amount", "rating", "progress"]);
const READ_ONLY = new Set([
  "autonumber",
  "ai_summary",
  "computed",
  "formula",
  "lookup",
  "owner",
  "reverse",
  "image",
  "payment",
]);
const BLOCKED = new Set(["member", "child_table", "attachment", "signature", "location", "scan"]);

export type InputKind =
  | "relation"
  | "address"
  | "text"
  | "textarea"
  | "number"
  | "date"
  | "datetime"
  | "single_select"
  | "multi_select"
  | "boolean";

/** The editor a type uses, or null when the type is blocked or read-only on the site. */
export function inputKind(type: string): InputKind | null {
  if (type === "relation") return "relation";
  if (type === "address") return "address";
  if (TEXT.has(type)) return "text";
  if (AREA.has(type)) return "textarea";
  if (NUMERIC.has(type)) return "number";
  if (type === "date") return "date";
  if (type === "datetime") return "datetime";
  if (type === "single_select" || type === "select") return "single_select";
  if (type === "multi_select") return "multi_select";
  if (type === "boolean") return "boolean";
  return null;
}

export function isBlockedType(type: string): boolean {
  return BLOCKED.has(type) || (!READ_ONLY.has(type) && inputKind(type) === null);
}

export function isEditableType(type: string): boolean {
  return inputKind(type) !== null;
}

export function isNumericType(type: string): boolean {
  return NUMERIC.has(type);
}
