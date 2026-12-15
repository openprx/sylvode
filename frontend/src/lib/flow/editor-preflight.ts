/** Pure validation must finish before any native mutation, commit, fork or undo grouping. */
import type { Node } from 'prosemirror-model';
import { safeEditorHref, type FlowBlock } from './editor-schema';
import { EditorPreflightError } from './editor-batch';
const kinds: ReadonlySet<string> = new Set<FlowBlock>([
	'paragraph',
	'heading',
	'bulletItem',
	'orderedItem',
	'todoItem',
	'blockquote',
	'toggle',
	'divider',
	'codeBlock',
	'image',
	'attachment',
	'childPage'
]);
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const DETAIL_KEYS = ['alt', 'caption', 'name', 'mime'] as const;
const MARK_KINDS: ReadonlySet<string> = new Set(['bold', 'italic', 'strike', 'code', 'link']);
/** ProseMirror `Node` instances are immutable; memoise blocks that have already passed validation so
 * typing in one paragraph does not re-scan every character of every unchanged block in the page. */
const validatedBlocks = new WeakSet<Node>();

function validateBlock(block: Node, invalid: (reason: string) => never): void {
	if (validatedBlocks.has(block)) return;
	try {
		block.check();
	} catch {
		invalid('Unsupported or invalid editor content.');
	}
	if (!kinds.has(block.type.name)) invalid('Unsupported editor block.');
	const depth = block.attrs.indent;
	if (!Number.isInteger(depth) || depth < 0 || depth > 7) invalid('Invalid block depth.');
	if (block.type.name === 'heading' && ![1, 2, 3].includes(block.attrs.level))
		invalid('Invalid heading level.');
	if (
		block.type.name === 'orderedItem' &&
		(!Number.isInteger(block.attrs.order) || block.attrs.order < 1 || block.attrs.order > 1_000_000)
	)
		invalid('Invalid list number.');
	if (block.type.name === 'todoItem' && typeof block.attrs.checked !== 'boolean')
		invalid('Invalid checkbox state.');
	if (block.type.name === 'toggle' && typeof block.attrs.collapsed !== 'boolean')
		invalid('Invalid toggle state.');
	if (
		(block.type.name === 'image' || block.type.name === 'attachment') &&
		!UUID_RE.test(String(block.attrs.asset_id ?? ''))
	)
		invalid('Upload or copy a file before inserting it.');
	if (block.type.name === 'childPage' && !UUID_RE.test(String(block.attrs.child_page_id ?? '')))
		invalid('Choose an authorized page first.');
	for (const key of DETAIL_KEYS)
		if (
			key in block.attrs &&
			(typeof block.attrs[key] !== 'string' || block.attrs[key].length > 4096)
		)
			invalid('Invalid block details.');
	block.forEach((text) => {
		if (!text.isText) invalid('Unsupported inline content.');
		const raw = text.text ?? '';
		for (let i = 0; i < raw.length; i += 1) {
			const code = raw.charCodeAt(i);
			if (code >= 0xd800 && code <= 0xdbff) {
				const next = i + 1 < raw.length ? raw.charCodeAt(i + 1) : 0;
				if (next >= 0xdc00 && next <= 0xdfff) {
					i += 1;
				} else {
					invalid('Invalid Unicode text.');
				}
			} else if (code >= 0xdc00 && code <= 0xdfff) {
				invalid('Invalid Unicode text.');
			}
		}
		for (const mark of text.marks) {
			if (!MARK_KINDS.has(mark.type.name)) invalid('Unsupported inline formatting.');
			if (
				mark.type.name === 'link' &&
				(typeof mark.attrs.href !== 'string' || !safeEditorHref(mark.attrs.href))
			)
				invalid('Unsafe link address.');
		}
	});
	validatedBlocks.add(block);
}

export function preflightEditorDocument(node: Node, indexed: boolean): void {
	const invalid = (reason: string): never => {
		throw new EditorPreflightError(reason);
	};
	if (node.type.name !== 'doc' || !node.childCount) invalid('Unsupported editor document.');
	let previous = -1;
	node.forEach((block) => {
		validateBlock(block, invalid);
		const depth = block.attrs.indent as number;
		if (indexed && depth > previous + 1) invalid('Block nesting skips a parent.');
		previous = depth;
	});
}
