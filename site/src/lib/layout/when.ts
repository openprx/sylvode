import type { CelProgram } from "../rules/cel";
import type { RefScope } from "./types";

/**
 * Display-only evaluation of a node `when` and computed `{cel}` text, in the `layout_when`
 * environment (variables `params`, `data`, `slot`, `viewer`) of the vendored rules mirror. The
 * server decides access on every read and action; this only hides, shows or fills in. Any compile
 * or evaluation failure fails closed: hidden for `when`, empty for text. Mirror of
 * `frontend/src/lib/layout/when.ts`.
 *
 * The CEL engine is a separate chunk. A layout that uses `when` or `{cel}` calls `loadCel()` before
 * it renders (see `specNeedsCel`); until the engine is loaded every expression fails closed.
 */

type CelModule = typeof import("../rules/cel");

let engine: CelModule | null = null;

/** Whether a spec holds a `when` expression or a computed `{cel}` value anywhere. */
export function specNeedsCel(spec: unknown): boolean {
  if (Array.isArray(spec)) return spec.some(specNeedsCel);
  if (spec === null || typeof spec !== "object") return false;
  for (const [key, value] of Object.entries(spec)) {
    if (key === "cel" && typeof value === "string") return true;
    if (key === "when" && typeof value === "string" && value.trim() !== "") return true;
    if (specNeedsCel(value)) return true;
  }
  return false;
}

/** Loads the CEL engine once; resolves when expressions can be evaluated. */
export async function loadCel(): Promise<void> {
  engine ??= await import("../rules/cel");
}

type Vars = Pick<RefScope, "params" | "data" | "slot" | "viewer">;

const CACHE_LIMIT = 256;
const programs = new Map<string, CelProgram | null>();

function program(source: string): CelProgram | null {
  if (!engine) return null;
  const cached = programs.get(source);
  if (cached !== undefined) return cached;
  const compiled = engine.compile(source, "layout_when");
  if (programs.size >= CACHE_LIMIT) programs.clear();
  const value = compiled.ok ? compiled.program : null;
  programs.set(source, value);
  return value;
}

function variables(scope: Vars) {
  return { params: scope.params, data: scope.data, slot: scope.slot, viewer: scope.viewer };
}

/** Whether a node is shown. No expression means shown; an error means hidden. */
export function evaluateWhen(expression: string | null | undefined, scope: Vars): boolean {
  if (typeof expression !== "string" || expression.trim() === "") return true;
  const compiled = program(expression);
  if (!compiled) return false;
  const result = compiled.evalBool(variables(scope));
  return result.ok && result.value;
}

/** The text of a computed `{cel}` value; empty on any error or a non-scalar result. */
export function evaluateText(expression: string, scope: Vars): string {
  const compiled = program(expression);
  if (!compiled) return "";
  const result = compiled.evaluate(variables(scope));
  if (!result.ok) return "";
  const value = result.value;
  if (typeof value === "string") return value;
  if (typeof value === "number" || typeof value === "bigint" || typeof value === "boolean") {
    return String(value);
  }
  return "";
}
