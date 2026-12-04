/**
 * Unit tests for preferred project view helpers and auto-key / auto-slug generators
 * (`src/lib/project/preferred-view.ts`).
 *
 * Run standalone: `bun tests/preferred-view.test.ts`
 */
import { Suite, assert, assertEqual, finish } from './support/harness';
import { suggestProjectKey, suggestWorkspaceSlug } from '../src/lib/project/preferred-view';

const suite = new Suite('preferred-view');

suite.check('suggestProjectKey handles multi-word, single-word, and non-ASCII names', () => {
	assertEqual(suggestProjectKey(''), '', 'empty');
	assertEqual(suggestProjectKey('Mobile App Platform'), 'MAP', 'multi-word initials');
	assertEqual(suggestProjectKey('Sylvode'), 'SYLVOD', 'single word truncated to 6');
	const zhKey = suggestProjectKey('云杉纸物商店');
	assert(/^[A-Z0-9]{2,10}$/.test(zhKey), `valid uppercase key for Chinese name: ${zhKey}`);
});

suite.check('suggestWorkspaceSlug produces valid slugs for ASCII and non-ASCII names', () => {
	assertEqual(suggestWorkspaceSlug(''), '', 'empty');
	assertEqual(suggestWorkspaceSlug('Product Team 2026'), 'product-team-2026', 'ascii slug');
	const zhSlug = suggestWorkspaceSlug('研发核心空间');
	assert(/^[a-z0-9-]+$/.test(zhSlug), `valid slug for Chinese name: ${zhSlug}`);
});

finish(suite.result());
