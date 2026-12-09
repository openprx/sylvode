/**
 * Human-friendly key/label helpers shared across form creation, designer, and actions.
 */

export function slugifyKey(input: string, fallback = ''): string {
	const ascii = input
		.normalize('NFKD')
		.replace(/[\u0300-\u036f]/g, '')
		.toLowerCase()
		.replace(/[^a-z0-9]+/g, '_')
		.replace(/^_+|_+$/g, '')
		.replace(/_+/g, '_');

	if (!ascii) return fallback;
	const prefixed = /^[0-9]/.test(ascii) ? `f_${ascii}` : ascii;
	return prefixed.slice(0, 64);
}

export function uniqueSlugKey(
	input: string,
	existingKeys: Iterable<string>,
	fallbackPrefix = 'field'
): string {
	const used = new Set(Array.from(existingKeys, (item) => item.trim()).filter(Boolean));
	const base = slugifyKey(input);

	if (base) {
		if (!used.has(base)) return base;
		let index = 2;
		while (used.has(`${base}_${index}`)) index += 1;
		return `${base}_${index}`;
	}

	const cleanPrefix = slugifyKey(fallbackPrefix, 'field');
	let index = 1;
	while (used.has(`${cleanPrefix}_${index}`)) index += 1;
	return `${cleanPrefix}_${index}`;
}

export function humanizeKey(key: string): string {
	const trimmed = key.trim();
	if (!trimmed) return '';
	if (!/[_-]/.test(trimmed) && /\s/.test(trimmed)) return trimmed;
	const parts = trimmed.split(/[_-]+/).filter(Boolean);
	if (parts.length === 0) return trimmed;
	return parts.map((part) => part.charAt(0).toUpperCase() + part.slice(1)).join(' ');
}

export function transitionDisplayLabel(row: Record<string, unknown>): string {
	const explicit = typeof row.label === 'string' ? row.label.trim() : '';
	if (explicit) return explicit;
	const key = typeof row.key === 'string' ? row.key : '';
	return humanizeKey(key) || key;
}

export function templateDisplayInfo(
	template: { package_key: string; summary: Record<string, string> | null },
	language: string | null | undefined
): { title: string; description: string } {
	const lang = (language ?? 'en').slice(0, 2);
	const rawSummary = (template.summary?.[lang] ?? template.summary?.en ?? '').trim();
	const keySegment =
		template.package_key.split(/[./]/).filter(Boolean).pop() ?? template.package_key;
	const fallbackTitle = humanizeKey(keySegment);

	if (!rawSummary) {
		return { title: fallbackTitle, description: '' };
	}

	const splitMatch = rawSummary.match(/^([^:：\n—-]{2,36})\s*(?:[:：]|—|\s-\s)\s*(.+)$/s);
	if (splitMatch) {
		return {
			title: splitMatch[1].trim(),
			description: splitMatch[2].trim()
		};
	}

	return {
		title: fallbackTitle,
		description: rawSummary
	};
}
