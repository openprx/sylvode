/**
 * Pure helper tests for right-click quote-comment formatting, mention sanitization, and positioning.
 *
 * Run standalone: `bun tests/quote-comment.test.ts`
 */

import {
	clampPopoverPosition,
	composeQuotedComment,
	formatQuotedBlock,
	sanitizeQuotedMentions
} from '../src/lib/components/comments/quote-comment';
import { Suite, assert, assertEqual, finish } from './support/harness';

const suite = new Suite('quote-comment');

suite.check('sanitizes bare @mentions in quoted text without altering emails or code spans', () => {
	assertEqual(
		sanitizeQuotedMentions('请 @rf-core-agent 和 @张三 核查，邮件发 alice@example.com。'),
		'请 `@rf-core-agent` 和 `@张三` 核查，邮件发 alice@example.com。',
		'bare mentions are wrapped while emails stay untouched'
	);
	assertEqual(
		sanitizeQuotedMentions('already `@prx-agent` in code'),
		'already `@prx-agent` in code',
		'existing inline code span stays intact'
	);
	assertEqual(
		sanitizeQuotedMentions('multi word @John Doe ok'),
		'multi word `@John` Doe ok',
		'leading @ token is masked inside backticks'
	);
});

suite.check('formats multi-line quoted text with optional bold author prefix', () => {
	assertEqual(
		formatQuotedBlock('第一行 @sv-agent。\n\n第二行内容', 'rf-core-agent'),
		'> **rf-core-agent**：第一行 `@sv-agent`。\n> 第二行内容',
		'multi-line quote includes sanitized mention and author prefix'
	);
	assertEqual(formatQuotedBlock('plain quote'), '> plain quote', 'quote without author');
	assertEqual(formatQuotedBlock('   \n  '), '', 'blank quote returns empty string');
});

suite.check('composes quoted comment and respects optional author mention chip', () => {
	assertEqual(
		composeQuotedComment({
			quote: '每条带三样：现象和上下文',
			authorLabel: 'rf-core-agent',
			body: '建议补充复现步骤。'
		}),
		'> **rf-core-agent**：每条带三样：现象和上下文\n\n建议补充复现步骤。',
		'no auto-mention when chip is off'
	);

	assertEqual(
		composeQuotedComment({
			quote: '每条带三样',
			authorLabel: 'rf-core-agent',
			body: '建议补充复现步骤。',
			mentionAuthorName: 'rf-core-agent'
		}),
		'> **rf-core-agent**：每条带三样\n\n@rf-core-agent 建议补充复现步骤。',
		'prepends @author when chip is toggled on'
	);

	// Does not duplicate @author when user already typed it in body.
	assertEqual(
		composeQuotedComment({
			quote: '每条带三样',
			authorLabel: 'rf-core-agent',
			body: '请 @rf-core-agent 跟进',
			mentionAuthorName: 'rf-core-agent'
		}),
		'> **rf-core-agent**：每条带三样\n\n请 @rf-core-agent 跟进',
		'avoids duplicating explicit @author already in body'
	);
});

suite.check('clamps popover position inside viewport and flips above when near bottom', () => {
	const nearRightBottom = clampPopoverPosition({
		anchorX: 1200,
		anchorY: 750,
		width: 440,
		height: 320,
		viewportWidth: 1280,
		viewportHeight: 800
	});
	assert(nearRightBottom.left + 440 <= 1280 - 12, `overflow right: ${nearRightBottom.left}`);
	assert(nearRightBottom.top < 750, `should flip above anchor: ${nearRightBottom.top}`);
	assert(nearRightBottom.top >= 12, `overflow top: ${nearRightBottom.top}`);

	const normal = clampPopoverPosition({
		anchorX: 200,
		anchorY: 200,
		width: 440,
		height: 280,
		viewportWidth: 1280,
		viewportHeight: 800
	});
	assertEqual(normal.left, 200, 'normal horizontal placement');
	assertEqual(normal.top, 206, 'normal vertical placement below anchor');
});

finish(suite.result());
