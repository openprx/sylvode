/**
 * Issue, comment and proposal markdown is rendered with `{@html}`. Raw HTML must stay escaped.
 * A previous `<video>` passthrough re-inserted the matched source unchanged.
 *
 * Run standalone: `bun tests/markdown-sanitize.test.ts`
 */

import { renderMarkdown } from '../src/lib/utils/markdown';
import { Suite, assert, finish } from './support/harness';

const suite = new Suite('markdown-sanitize');

suite.check('does not pass a video element through', () => {
	const html = renderMarkdown('<video src=x onerror=alert(1)><script>alert(1)</script></video>');
	const lower = html.toLowerCase();
	assert(!lower.includes('<video'), html);
	assert(!lower.includes('<script'), html);
	assert(lower.includes('&lt;video'), html);
	assert(lower.includes('&lt;script'), html);
});

suite.check('escapes a raw image tag', () => {
	const html = renderMarkdown('<img src=x onerror=alert(1)>');
	assert(!html.includes('<img'), html);
	assert(html.includes('&lt;img'), html);
});

suite.check('still renders an allowed markdown link', () => {
	const html = renderMarkdown('[docs](https://example.com/docs)');
	assert(html.includes('<a href="https://example.com/docs"'), html);
	assert(html.includes('rel="noopener noreferrer"'), html);
});

suite.check('allows root-relative links and rejects protocol-relative URLs', () => {
	const local = renderMarkdown('[page](/workspace/w1/market)');
	assert(local.includes('<a href="/workspace/w1/market"'), local);

	const protoLink = renderMarkdown('[evil](//evil.example/phish)');
	assert(!protoLink.includes('<a '), protoLink);

	const protoImg = renderMarkdown('![evil](//evil.example/pixel.png)');
	assert(!protoImg.includes('<img '), protoImg);
});

suite.check('renders markdown blockquotes while escaping raw HTML inside them', () => {
	const html = renderMarkdown('> **Alice**: hello <script>alert(1)</script>\n> second line');
	assert(html.startsWith('<blockquote>'), html);
	assert(html.endsWith('</blockquote>'), html);
	assert(html.includes('<strong>Alice</strong>'), html);
	assert(html.includes('&lt;script&gt;'), html);
	assert(!html.includes('<script>'), html);
	assert(html.includes('<p>second line</p>'), html);
});

finish(suite.result());
