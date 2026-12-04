import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { get } from 'svelte/store';
import { init, interpolate, locale, register, t } from '../src/lib/i18n/svelte-i18n';
import { API_ERROR_CODES, describeResult } from '../src/lib/i18n/describe';

const ROOT = new URL('..', import.meta.url).pathname;
const enDict = JSON.parse(readFileSync(join(ROOT, 'src/lib/i18n/en.json'), 'utf8')) as Record<
	string,
	unknown
>;
const zhDict = JSON.parse(readFileSync(join(ROOT, 'src/lib/i18n/zh.json'), 'utf8')) as Record<
	string,
	unknown
>;
const marketEnDict = JSON.parse(
	readFileSync(join(ROOT, 'src/lib/market/locale.en.json'), 'utf8')
) as Record<string, unknown>;

function readKey(dict: Record<string, unknown>, path: string): string {
	let node: unknown = dict;
	for (const part of path.split('.')) {
		assert.ok(node && typeof node === 'object' && part in node, `missing key ${path}`);
		node = (node as Record<string, unknown>)[part];
	}
	assert.equal(typeof node, 'string', `${path} must be a string`);
	return node as string;
}

test('ICU plural interpolation renders all 5 EN plural strings cleanly for count 0, 1, 5', () => {
	const cases: Array<{
		source: Record<string, unknown>;
		key: string;
		expected: Record<number, string>;
	}> = [
		{
			source: enDict,
			key: 'forms.removeFieldConfirm.body',
			expected: {
				0: '0 stored values are deleted when you save the design. Until then you can undo the removal.',
				1: '1 stored value is deleted when you save the design. Until then you can undo the removal.',
				5: '5 stored values are deleted when you save the design. Until then you can undo the removal.'
			}
		},
		{
			source: marketEnDict,
			key: 'market.areaOps',
			expected: {
				0: '0 operations',
				1: '1 operation',
				5: '5 operations'
			}
		},
		{
			source: marketEnDict,
			key: 'market.index.someStale',
			expected: {
				0: '0 sources are out of date',
				1: '1 source is out of date',
				5: '5 sources are out of date'
			}
		},
		{
			source: marketEnDict,
			key: 'market.index.pluginCount',
			expected: {
				0: '0 plugins',
				1: '1 plugin',
				5: '5 plugins'
			}
		},
		{
			source: marketEnDict,
			key: 'market.index.warnings',
			expected: {
				0: '0 warnings from the last fetch',
				1: '1 warning from the last fetch',
				5: '5 warnings from the last fetch'
			}
		}
	];

	for (const item of cases) {
		const template = readKey(item.source, item.key);
		for (const count of [0, 1, 5]) {
			const rendered = interpolate(template, { count });
			assert.equal(rendered, item.expected[count], `${item.key} (count=${count})`);
			assert.ok(
				!rendered.includes('{count, plural,'),
				`${item.key} leaked raw ICU syntax: ${rendered}`
			);
			assert.ok(!rendered.includes('#'), `${item.key} leaked unreplaced #: ${rendered}`);
		}
	}
});

test('interpolate handles exact plural selectors, nested placeholders, and plain variables', () => {
	const tpl =
		'{count, plural, =0 {No items in {box}} one {# item in {box}} other {# items in {box}}}';
	assert.equal(interpolate(tpl, { count: 0, box: 'Inbox' }), 'No items in Inbox');
	assert.equal(interpolate(tpl, { count: 1, box: 'Inbox' }), '1 item in Inbox');
	assert.equal(interpolate(tpl, { count: 4, box: 'Inbox' }), '4 items in Inbox');
	assert.equal(interpolate('Hello {name}', { name: 'Sylvode' }), 'Hello Sylvode');
});

test('every API_ERROR_CODES entry has a non-empty translation in both zh.json and en.json', () => {
	assert.ok(API_ERROR_CODES.size >= 24, 'expected common API error codes to be registered');
	for (const code of API_ERROR_CODES) {
		const zhMsg = readKey(zhDict, `errors.api.${code}`);
		const enMsg = readKey(enDict, `errors.api.${code}`);
		assert.ok(zhMsg.trim().length > 0, `zh errors.api.${code} is empty`);
		assert.ok(enMsg.trim().length > 0, `en errors.api.${code} is empty`);
	}
});

test('describeResult resolves messageKey, error_code, and prevents raw English leak in zh locale', async () => {
	register('zh', async () => zhDict);
	register('en', async () => enDict);
	init({ fallbackLocale: 'zh', initialLocale: 'zh' });
	await Promise.resolve();
	await Promise.resolve();

	// 1. messageKey wins over error_code and message
	const customTranslate = (key: string) => `<${key}>`;
	assert.equal(
		describeResult(
			{
				messageKey: 'transport.networkError',
				error_code: 'forbidden',
				message: 'Forbidden'
			},
			'操作失败',
			customTranslate
		),
		'<transport.networkError>'
	);

	// 2. Known error_code resolves to localized errors.api.<code>
	locale.set('zh');
	await Promise.resolve();
	assert.equal(
		describeResult({ error_code: 'forbidden', message: 'Forbidden by RBAC policy' }, '操作失败'),
		readKey(zhDict, 'errors.api.forbidden')
	);
	assert.equal(
		describeResult({ error_code: 'SLUG_EXISTS', message: 'slug already taken' }, '创建失败'),
		readKey(zhDict, 'errors.api.slug_exists')
	);

	// 3. In Chinese locale, raw English server prose yields to localized Chinese fallback
	assert.equal(
		describeResult({ message: 'workspace slug already exists in database' }, '保存失败'),
		'保存失败'
	);

	// 4. In Chinese locale, already-Chinese server message is kept
	assert.equal(describeResult({ message: '内容不能为空' }, '提交失败'), '内容不能为空');

	// 5. In Chinese locale, unknown error_code still avoids raw English leak when fallback is Chinese
	assert.equal(
		describeResult(
			{ error_code: 'some_future_error', message: 'Unexpected server error' },
			'操作失败，请重试'
		),
		'操作失败，请重试'
	);

	// 6. In English locale, error_code resolves to EN copy and server prose stays helpful
	locale.set('en');
	await Promise.resolve();
	await Promise.resolve();
	assert.equal(
		describeResult({ error_code: 'not_found', message: 'row missing' }, 'Failed to load'),
		readKey(enDict, 'errors.api.not_found')
	);
	assert.equal(
		describeResult({ message: 'Custom server validation detail' }, 'Save failed'),
		'Custom server validation detail'
	);
	assert.equal(
		get(t)('forms.removeFieldConfirm.body', { values: { count: 1 } }),
		'1 stored value is deleted when you save the design. Until then you can undo the removal.'
	);

	// Reset locale back to default
	locale.set('zh');
});
