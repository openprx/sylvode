/**
 * Visual select-options bidirectional serialization (`src/lib/forms/select-options.ts`).
 *
 * Run standalone: `bun tests/forms-page/select-options.test.ts`
 */
import { Suite, assert, assertDeepEqual, assertEqual, finish } from '../support/harness';
import { installSvelteSsr } from '../support/svelte-ssr';

await installSvelteSsr();
const {
	OPTION_SWATCH_PRESETS,
	createSelectOptionRow,
	parseSelectOptionRows,
	selectOptionTextSignature,
	serializeSelectOptionRows
} = await import('../../src/lib/forms/select-options');

const suite = new Suite('forms-page/select-options');

suite.check('preset swatches produce valid 6-digit hex colors', () => {
	assert(OPTION_SWATCH_PRESETS.length >= 6, 'at least 6 presets');
	for (const preset of OPTION_SWATCH_PRESETS) {
		assert(/^#[0-9a-f]{6}$/i.test(preset.hex), `invalid preset hex: ${preset.hex}`);
	}
});

suite.check(
	'parseSelectOptionRows and serializeSelectOptionRows round-trip all 6 text fields',
	() => {
		const blue = OPTION_SWATCH_PRESETS[0].hex;
		const green = OPTION_SWATCH_PRESETS[1].hex;

		const initial = {
			optionsText: 'Draft\nApproved\nLegacy',
			optionColorsText: `Draft: ${blue}\nApproved: ${green}`,
			optionDisabledText: 'Legacy',
			optionArchivedText: 'Legacy',
			optionDescriptionsText: 'Draft: Waiting for submission\nApproved: Ready to ship',
			optionGroupsText: 'Draft: Active\nApproved: Active\nLegacy: Closed'
		};

		const parsed = parseSelectOptionRows(initial);
		assertEqual(parsed.length, 3, 'three rows parsed');
		assertEqual(parsed[0].label, 'Draft', 'first label');
		assertEqual(parsed[0].color, blue, 'first color');
		assertEqual(parsed[0].group, 'Active', 'first group');
		assertEqual(parsed[0].description, 'Waiting for submission', 'first description');
		assertEqual(parsed[0].disabled, false, 'first not disabled');
		assertEqual(parsed[2].disabled, true, 'third disabled');
		assertEqual(parsed[2].archived, true, 'third archived');

		const roundTripped = serializeSelectOptionRows(parsed);
		assertDeepEqual(roundTripped, initial, 'round-trip preserves all 6 text fields');
	}
);

suite.check('serializeSelectOptionRows skips blank labels and deduplicates entries', () => {
	const rows = [
		createSelectOptionRow({ label: '  Open  ', color: OPTION_SWATCH_PRESETS[0].hex }),
		createSelectOptionRow({ label: '   ' }),
		createSelectOptionRow({ label: 'Open', color: OPTION_SWATCH_PRESETS[1].hex }),
		createSelectOptionRow({ label: 'Done', disabled: true })
	];

	const out = serializeSelectOptionRows(rows);
	assertEqual(out.optionsText, 'Open\nDone', 'blank and duplicate labels skipped');
	assertEqual(
		out.optionColorsText,
		`Open: ${OPTION_SWATCH_PRESETS[0].hex}`,
		'first occurrence color kept'
	);
	assertEqual(out.optionDisabledText, 'Done', 'disabled preserved');
});

suite.check('selectOptionTextSignature detects changes in any of the 6 fields', () => {
	const base = {
		optionsText: 'A',
		optionColorsText: '',
		optionDisabledText: '',
		optionArchivedText: '',
		optionDescriptionsText: '',
		optionGroupsText: ''
	};
	assert(
		selectOptionTextSignature(base) !==
			selectOptionTextSignature({ ...base, optionGroupsText: 'A: G1' }),
		'group change alters signature'
	);
});

finish(suite.result());
