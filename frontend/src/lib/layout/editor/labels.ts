import type { LayoutSpec, LayoutValidationError } from '../types';
import { nodeAt, type LayoutOp } from './ops';

/** The shape of svelte-i18n's `$t`. */
export type Translate = (key: string, options?: { values?: Record<string, unknown> }) => string;

/** A translation or, when the key has none, the fallback. */
function known(translate: Translate, key: string, fallback: string): string {
	const text = translate(key);
	return text === key ? fallback : text;
}

/** The name of a node type for people ("Field display"); an unknown type is shown as written. */
export function typeLabel(type: string, translate: Translate): string {
	return known(translate, `layout.editor.structure.type.${type}`, type);
}

/** The last segment of a path as a property name ("columns", "column span"). */
function propertyLabel(path: string, translate: Translate): string {
	const segment = path.slice(path.lastIndexOf('/') + 1);
	return known(translate, `layout.editor.structure.prop.${segment}`, segment);
}

/**
 * One sentence for the live status line: what an edit did, in words ("Added Text at position 3")
 * instead of the pointer paths of the op log. `reverted` is true for the op of an undo, where the
 * spec no longer holds the node the op names.
 */
export function describeOp(
	op: LayoutOp,
	spec: LayoutSpec,
	translate: Translate,
	reverted = false
): string {
	switch (op.op) {
		case 'insert':
		case 'remove': {
			const node = op.op === 'insert' ? op.after : op.before;
			const position = Number(op.path.slice(op.path.lastIndexOf('/') + 1)) + 1;
			return translate(`layout.editor.structure.op.${op.op}`, {
				values: { type: typeLabel(node.type, translate), position }
			});
		}
		case 'move': {
			const moved = nodeAt(spec, `${op.path}/${reverted ? op.before : op.after}`);
			return translate('layout.editor.structure.op.move', {
				values: {
					type: moved
						? typeLabel(moved.type, translate)
						: translate('layout.editor.structure.item'),
					from: op.before + 1,
					to: op.after + 1
				}
			});
		}
		case 'set': {
			const owner = op.path.includes('/props/') ? op.path.slice(0, op.path.indexOf('/props/')) : '';
			const node = owner ? nodeAt(spec, owner) : null;
			return translate(`layout.editor.structure.op.${node ? 'set' : 'setPlain'}`, {
				values: {
					what: propertyLabel(op.path, translate),
					type: node ? typeLabel(node.type, translate) : ''
				}
			});
		}
	}
}

/** What a validation error means for a person; the code is kept for the tooltip, not the text. */
export function errorMessage(error: LayoutValidationError, translate: Translate): string {
	return known(
		translate,
		`layout.editor.error.${error.code}`,
		error.message || translate('layout.editor.error.generic')
	);
}
