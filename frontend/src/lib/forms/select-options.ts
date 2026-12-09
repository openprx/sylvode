import {
	optionColorsToText,
	optionMetadataToText,
	parseOptionColorsText,
	parseOptionMetadataText,
	parseOptionsText
} from '#lib/forms/designer-schema.js';
import { sanitizeOptionColor } from '#lib/forms/field-options.js';

export interface SelectOptionRow {
	id: string;
	label: string;
	color: string;
	group: string;
	description: string;
	disabled: boolean;
	archived: boolean;
}

export interface SelectOptionTextFields {
	optionsText: string;
	optionColorsText: string;
	optionDisabledText: string;
	optionArchivedText: string;
	optionDescriptionsText: string;
	optionGroupsText: string;
}

export interface OptionSwatchPreset {
	key: string;
	hex: string;
}

function rgbToHex(r: number, g: number, b: number): string {
	const channel = (value: number) =>
		Math.max(0, Math.min(255, Math.round(value)))
			.toString(16)
			.padStart(2, '0');
	return `#${channel(r)}${channel(g)}${channel(b)}`;
}

export const OPTION_SWATCH_PRESETS: OptionSwatchPreset[] = [
	{ key: 'blue', hex: rgbToHex(59, 130, 246) },
	{ key: 'green', hex: rgbToHex(16, 185, 129) },
	{ key: 'amber', hex: rgbToHex(245, 158, 11) },
	{ key: 'red', hex: rgbToHex(239, 68, 68) },
	{ key: 'purple', hex: rgbToHex(139, 92, 246) },
	{ key: 'pink', hex: rgbToHex(236, 72, 153) },
	{ key: 'teal', hex: rgbToHex(20, 184, 166) },
	{ key: 'slate', hex: rgbToHex(100, 116, 139) }
];

let rowCounter = 0;

export function createSelectOptionRow(initial: Partial<SelectOptionRow> = {}): SelectOptionRow {
	rowCounter += 1;
	return {
		id: initial.id ?? `opt_${rowCounter}`,
		label: initial.label ?? '',
		color: sanitizeOptionColor(initial.color ?? ''),
		group: initial.group ?? '',
		description: initial.description ?? '',
		disabled: Boolean(initial.disabled),
		archived: Boolean(initial.archived)
	};
}

export function selectOptionTextSignature(fields: SelectOptionTextFields): string {
	return [
		fields.optionsText,
		fields.optionColorsText,
		fields.optionDisabledText,
		fields.optionArchivedText,
		fields.optionDescriptionsText,
		fields.optionGroupsText
	].join('\u001e');
}

export function parseSelectOptionRows(fields: SelectOptionTextFields): SelectOptionRow[] {
	const options = parseOptionsText(fields.optionsText);
	const colors = parseOptionColorsText(fields.optionColorsText);
	const disabled = new Set(parseOptionsText(fields.optionDisabledText));
	const archived = new Set(parseOptionsText(fields.optionArchivedText));
	const descriptions = parseOptionMetadataText(fields.optionDescriptionsText);
	const groups = parseOptionMetadataText(fields.optionGroupsText);

	return options.map((label, index) =>
		createSelectOptionRow({
			id: `parsed_${index}_${label}`,
			label,
			color: colors[label] ?? '',
			group: groups[label] ?? '',
			description: descriptions[label] ?? '',
			disabled: disabled.has(label),
			archived: archived.has(label)
		})
	);
}

export function serializeSelectOptionRows(rows: SelectOptionRow[]): SelectOptionTextFields {
	const seen = new Set<string>();
	const labels: string[] = [];
	const colors: Record<string, string> = {};
	const disabled: string[] = [];
	const archived: string[] = [];
	const descriptions: Record<string, string> = {};
	const groups: Record<string, string> = {};

	for (const row of rows) {
		const label = row.label.trim();
		if (!label || seen.has(label)) continue;
		seen.add(label);
		labels.push(label);

		const color = sanitizeOptionColor(row.color);
		if (color) colors[label] = color;
		if (row.disabled) disabled.push(label);
		if (row.archived) archived.push(label);
		if (row.description.trim()) descriptions[label] = row.description.trim();
		if (row.group.trim()) groups[label] = row.group.trim();
	}

	return {
		optionsText: labels.join('\n'),
		optionColorsText: optionColorsToText(colors),
		optionDisabledText: disabled.join('\n'),
		optionArchivedText: archived.join('\n'),
		optionDescriptionsText: optionMetadataToText(descriptions),
		optionGroupsText: optionMetadataToText(groups)
	};
}
