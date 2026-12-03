import { expect, test } from "bun:test";
import { renderMarkdown } from "../src/lib/layout/markdown";

test("inline code spans are protected from emphasis, bold, and link formatting", () => {
  expect(renderMarkdown("Use `a*b*c` for multiplication")).toBe(
    "<p>Use <code>a*b*c</code> for multiplication</p>",
  );
  expect(renderMarkdown("Literal `**bold**` and `[link](https://example.com)` stay raw")).toBe(
    "<p>Literal <code>**bold**</code> and <code>[link](https://example.com)</code> stay raw</p>",
  );
  expect(renderMarkdown("Mix *em* and **strong** with `x*y*z`")).toBe(
    "<p>Mix <em>em</em> and <strong>strong</strong> with <code>x*y*z</code></p>",
  );
});

test("inline code inside a markdown link label stays intact", () => {
  expect(renderMarkdown("Read [`a*b*c`](/docs)", "", (href) => `/site${href}`)).toBe(
    '<p>Read <a href="/site/docs" data-app-route="/docs"><code>a*b*c</code></a></p>',
  );
});

test("HTML inside inline code is escaped and unsafe links are dropped", () => {
  expect(renderMarkdown("Tag `<script>alert(1)</script>` and [bad](javascript:void)")).toBe(
    "<p>Tag <code>&lt;script&gt;alert(1)&lt;/script&gt;</code> and bad</p>",
  );
});
