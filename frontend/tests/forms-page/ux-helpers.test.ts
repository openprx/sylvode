/**
 * Human-friendly key/label helpers (`src/lib/forms/ux-helpers.ts`).
 *
 * Run standalone: `bun tests/forms-page/ux-helpers.test.ts`
 */
import { Suite, assertDeepEqual, assertEqual, finish } from '../support/harness';
import {
	humanizeKey,
	slugifyKey,
	templateDisplayInfo,
	transitionDisplayLabel,
	uniqueSlugKey
} from '../../src/lib/forms/ux-helpers';

const suite = new Suite('forms-page/ux-helpers');

suite.check('slugifyKey generates clean snake_case identifiers', () => {
	assertEqual(slugifyKey('Customer Orders'), 'customer_orders', 'basic words');
	assertEqual(slugifyKey('  Bug-Tracker #2026! '), 'bug_tracker_2026', 'punctuation');
	assertEqual(slugifyKey('123 Orders'), 'f_123_orders', 'leading digits prefixed');
	assertEqual(slugifyKey('客户订单'), '', 'non-ascii returns fallback');
	assertEqual(slugifyKey('客户订单', 'custom_form'), 'custom_form', 'explicit fallback');
});

suite.check('uniqueSlugKey deduplicates against existing keys and handles non-ASCII', () => {
	assertEqual(uniqueSlugKey('Customer Name', [], 'field'), 'customer_name', 'fresh slug');
	assertEqual(
		uniqueSlugKey('Customer Name', ['customer_name'], 'field'),
		'customer_name_2',
		'deduplicated slug'
	);
	assertEqual(
		uniqueSlugKey('客户姓名', ['text_1'], 'text'),
		'text_2',
		'non-ascii falls back to numbered prefix'
	);
});

suite.check('humanizeKey formats snake_case and kebab-case keys', () => {
	assertEqual(humanizeKey('approve_order'), 'Approve Order', 'snake_case');
	assertEqual(humanizeKey('submit-for-review'), 'Submit For Review', 'kebab-case');
	assertEqual(humanizeKey('Already Friendly'), 'Already Friendly', 'already spaced');
	assertEqual(humanizeKey(''), '', 'empty');
});

suite.check('transitionDisplayLabel prefers explicit label and falls back to humanized key', () => {
	assertEqual(
		transitionDisplayLabel({ key: 'approve_order', label: '确认审批' }),
		'确认审批',
		'explicit label'
	);
	assertEqual(
		transitionDisplayLabel({ key: 'approve_order', label: '   ' }),
		'Approve Order',
		'blank label falls back to humanized key'
	);
	assertEqual(transitionDisplayLabel({ key: 'ship_now' }), 'Ship Now', 'missing label');
});

suite.check('templateDisplayInfo extracts warm title and description', () => {
	assertDeepEqual(
		templateDisplayInfo(
			{
				package_key: 'sylvode.crm.leads',
				summary: {
					zh: '销售线索管理：追踪客户咨询、跟进阶段与成交金额。',
					en: 'Sales Leads: Track inquiries, follow-ups, and deal amounts.'
				}
			},
			'zh-CN'
		),
		{
			title: '销售线索管理',
			description: '追踪客户咨询、跟进阶段与成交金额。'
		},
		'splits localized title and description on full-width colon'
	);

	assertDeepEqual(
		templateDisplayInfo(
			{
				package_key: 'restaurant_ordering',
				summary: {
					en: 'Complete menu, tables, and kitchen order tracking.'
				}
			},
			'en-US'
		),
		{
			title: 'Restaurant Ordering',
			description: 'Complete menu, tables, and kitchen order tracking.'
		},
		'falls back to humanized package_key title when summary has no prefix'
	);
});

finish(suite.result());
