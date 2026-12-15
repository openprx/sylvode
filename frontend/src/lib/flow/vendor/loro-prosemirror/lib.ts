import { atomicEditorWrite } from '../../editor-batch';
import { preflightEditorDocument } from '../../editor-preflight';
import {
	attachStructureContext,
	structuredRoot,
	structureEntries,
	structuredWriter,
	hasPageStructure,
	takePrecomputedEntries
} from './page-structure';
import { simpleDiff } from 'lib0/diff';
import { equalityDeep } from 'lib0/function';
import {
	type ContainerID,
	type Delta,
	isContainer,
	LoroDoc,
	type LoroEventBatch,
	LoroList,
	LoroMap,
	LoroText,
	LoroTree,
	type Value
} from 'loro-crdt';
import { type Attrs, Mark, Node, Schema } from 'prosemirror-model';
import { type EditorState, TextSelection } from 'prosemirror-state';
import type { EditorView } from 'prosemirror-view';

export type LoroChildrenListType = LoroList<LoroMap<LoroNodeContainerType> | LoroText>;
export type LoroNodeContainerType = {
	[CHILDREN_KEY]: LoroChildrenListType;
	[ATTRIBUTES_KEY]: LoroMap;
	[NODE_NAME_KEY]: string;
};

export type LoroDocType = LoroDoc<{
	doc: LoroMap<LoroNodeContainerType>;
	data: LoroMap;
}>;
export type LoroNode = LoroMap<LoroNodeContainerType>;
export type LoroContainer =
	| LoroChildrenListType
	| LoroMap<LoroNodeContainerType>
	| LoroText
	| LoroTree;
export type LoroType = LoroContainer | Value;

// Mapping from a Loro Container ID to a ProseMirror non-text node
// or to the children of a ProseMirror text node.
//
// - For an non-text, it will be a LoroMap mapping to a Node
// - For a text, it will be a LoroText mapping to several Nodes.
//   (PM stores rich text as arrays of text nodes, each one with its marks,
//   and that's why we have some conversion utilities between both)
//
// So ContainerID should always be of a LoroMap or a LoroText.
// Anything else is considered an error.
//
// A PM non-text node, it has attributes and children, which represents as a
// LoroMap with a `"attributes": LoroMap` and a `"children": LoroList` inside
// of it. Both that attributes and children are just part of the parent LoroMap
// structure, which is mapped to an actual node.
//
// See also: https://prosemirror.net/docs/guide/#doc.data_structures
export type LoroNodeMapping = Map<ContainerID, Node | Node[]>;

export const ROOT_DOC_KEY = 'doc';
export const ATTRIBUTES_KEY = 'attributes';
export const CHILDREN_KEY = 'children';
export const NODE_NAME_KEY = 'nodeName';
/**
 * Maps PM non-text nodes to their corresponding Loro Container IDs.
 */
export const WEAK_NODE_TO_LORO_CONTAINER_MAPPING = new WeakMap<Node, ContainerID>();

export function updateLoroToPmState(
	doc: LoroDocType,
	mapping: LoroNodeMapping,
	editorState: EditorState,
	containerId?: ContainerID,
	undoManager?: import('loro-crdt').UndoManager,
	origin = 'loroSyncPlugin'
) {
	const node = editorState.doc;
	const indexed = !containerId && hasPageStructure(doc);
	preflightEditorDocument(node, indexed);
	const requires5 = node.content.content.some((child) =>
		['image', 'attachment', 'childPage'].includes(child.type.name)
	);
	const needsFloor =
		requires5 &&
		(doc as LoroDoc).getMap('flow_editor_structure_meta').get('model') !== 'rich_page_v5';
	const initialEntries = indexed ? structureEntries(doc) : null;
	const protectStorage = indexed && (node.childCount > initialEntries!.length || needsFloor);
	attachStructureContext(mapping, doc, initialEntries);
	atomicEditorWrite(
		doc,
		() => {
			const map = containerId
				? (doc.getContainerById(containerId) as LoroMap<LoroNodeContainerType>)
				: doc.getMap(ROOT_DOC_KEY);
			const isInit = map.get('nodeName') == null;
			if (isInit) map.set('nodeName', node.type.name);
			updateLoroMap(map, node, mapping);
			doc.commit({ origin: isInit ? 'sys:init' : origin });
		},
		{ protectStorage, undoManager, groupIntent: protectStorage || origin === 'flow:doc-intent' }
	);
}

export function createNodeFromLoroObj(
	schema: Schema,
	obj: LoroNode,
	mapping: LoroNodeMapping
): Node;
export function createNodeFromLoroObj(
	schema: Schema,
	obj: LoroText,
	mapping: LoroNodeMapping
): Node[];
export function createNodeFromLoroObj(
	schema: Schema,
	obj: LoroNode | LoroText,
	mapping: LoroNodeMapping
): Node | Node[] | null {
	let retval: Node | Node[] | null = mapping.get(obj.id) ?? null;
	if (retval != null) {
		return retval;
	}

	if (obj instanceof LoroMap) {
		const attributes = getLoroMapAttributes(obj);
		const structureDoc = structuredRoot(obj, mapping);
		const structured = structureDoc ? structureEntries(structureDoc) : null;
		const children = getLoroMapChildren(obj);

		const nodeName = obj.get('nodeName');
		if (nodeName == null || typeof nodeName !== 'string') {
			throw new Error('Invalid nodeName');
		}

		const mappedChildren = (
			structured ? structured.map((entry) => entry.block) : children.toArray()
		)
			.flatMap((child, index) => {
				const mapped = createNodeFromLoroObj(schema, child as LoroNode, mapping);
				if (structured && mapped && !Array.isArray(mapped)) {
					const result = schema.node(
						mapped.type,
						{ ...mapped.attrs, indent: structured[index].depth },
						mapped.content,
						mapped.marks
					);
					mapping.set(child.id, result);
					WEAK_NODE_TO_LORO_CONTAINER_MAPPING.set(result, child.id);
					return result;
				}
				return mapped;
			})
			.filter((n) => n !== null);

		try {
			retval = schema.node(nodeName, attributes.toJSON(), mappedChildren);
			WEAK_NODE_TO_LORO_CONTAINER_MAPPING.set(retval, obj.id);
		} catch (e) {
			// An error occurred while creating the node.
			// This is probably a result of a concurrent action.
			console.error(e);
		}
	} else if (obj instanceof LoroText) {
		retval = [];
		for (const delta of obj.toDelta()) {
			if (delta.insert == null) {
				continue;
			}

			try {
				const marks = [];
				for (const [markName, mark] of Object.entries(delta.attributes ?? {})) {
					const markAttrs = valueToAttrs(mark);
					marks.push(schema.mark(markName, markAttrs ?? undefined));
				}
				retval.push(schema.text(delta.insert, marks));
			} catch (e) {
				// An error occurred while creating the node.
				// This is probably a result of a concurrent action.
				console.error(e);
			}
		}
	} else {
		/* v8 ignore next */
		throw new Error('Invalid LoroType');
	}

	if (retval != null) {
		if (!Array.isArray(retval)) {
			WEAK_NODE_TO_LORO_CONTAINER_MAPPING.set(retval, obj.id);
		}
		mapping.set(obj.id, retval);
	} else {
		mapping.delete(obj.id);
	}

	return retval;
}

export function createLoroChild(
	parentList: LoroChildrenListType,
	pos: number | null,
	nodeOrNodeList: Node | Node[],
	mapping: LoroNodeMapping
): LoroText | LoroMap {
	if (Array.isArray(nodeOrNodeList))
		return createLoroText(parentList, pos, nodeOrNodeList, mapping);
	const create = () => createLoroMap(parentList, pos, nodeOrNodeList, mapping);
	const storage = (
		parentList as LoroChildrenListType & {
			withStorageCreation?: (create: () => LoroMap) => LoroMap;
		}
	).withStorageCreation;
	return storage ? storage(create) : create();
}

export function createLoroText(
	parentList: LoroList,
	pos: number | null,
	nodes: Node[],
	mapping: LoroNodeMapping
): LoroText {
	const obj = parentList.insertContainer(pos ?? parentList.length, new LoroText()).getAttached()!;

	const delta: Delta<string>[] = nodes.map((node) => ({
		insert: node.text!,
		attributes: nodeMarksToAttributes(node.marks)
	}));
	obj.applyDelta(delta);

	mapping.set(obj.id, nodes);
	return obj;
}

export function updateLoroText(obj: LoroText, nodes: Node[], mapping: LoroNodeMapping) {
	mapping.set(obj.id, nodes);

	const content = nodes.map((p) => ({
		insert: p.text!,
		attributes: nodeMarksToAttributes(p.marks)
	}));
	const { insert, remove, index } = simpleDiff(
		obj.toString(),
		content.map((c) => c.insert).join('')
	);
	if (remove > 0) {
		obj.delete(index, remove);
	}
	if (insert.length) {
		obj.insert(index, insert);
	}

	// Only apply marks over ranges where the LoroText still disagrees with ProseMirror (ported from
	// upstream loro-prosemirror 0.4.4): avoids emitting redundant mark/unmark CRDT ops on every
	// keystroke inside both plain and formatted paragraphs.
	const styles = diffTextStyles(obj.toDelta(), content);
	if (styles != null) {
		obj.applyDelta(styles);
	}
}

function diffTextStyles(
	current: Delta<string>[],
	content: { insert: string; attributes: { [key: string]: Attrs } }[]
): Delta<string>[] | null {
	const styles: Delta<string>[] = [];
	let i = 0;
	let iUsed = 0;
	let j = 0;
	let jUsed = 0;
	while (i < current.length && j < content.length) {
		const currentRun = current[i];
		const contentRun = content[j];
		if (currentRun.insert == null) {
			i += 1;
			continue;
		}

		const length = Math.min(currentRun.insert.length - iUsed, contentRun.insert.length - jUsed);
		if (length > 0) {
			const patch = attributesPatch(currentRun.attributes ?? {}, contentRun.attributes);
			styles.push(patch != null ? { retain: length, attributes: patch } : { retain: length });
		}

		iUsed += length;
		if (iUsed === currentRun.insert.length) {
			i += 1;
			iUsed = 0;
		}
		jUsed += length;
		if (jUsed === contentRun.insert.length) {
			j += 1;
			jUsed = 0;
		}
	}

	while (styles.length > 0 && styles[styles.length - 1].attributes == null) {
		styles.pop();
	}
	return styles.length > 0 ? styles : null;
}

function attributesPatch(
	current: { [key: string]: Value | Attrs },
	wanted: { [key: string]: Attrs }
): { [key: string]: Attrs | null } | null {
	let patch: { [key: string]: Attrs | null } | null = null;
	for (const [key, attrs] of Object.entries(wanted)) {
		if (!equalityDeep(current[key], attrs)) {
			patch = patch ?? {};
			patch[key] = attrs;
		}
	}
	for (const key of Object.keys(current)) {
		if (!(key in wanted) && current[key] != null) {
			patch = patch ?? {};
			patch[key] = null;
		}
	}
	return patch;
}

function nodeMarksToAttributes(marks: readonly Mark[]): {
	[key: string]: Attrs;
} {
	const pattrs: { [key: string]: Attrs } = {};
	for (const mark of marks) {
		pattrs[mark.type.name] = mark.attrs;
	}
	return pattrs;
}

function valueToAttrs(value: Value | Attrs | null | undefined): Attrs | null {
	if (
		value != null &&
		typeof value === 'object' &&
		!Array.isArray(value) &&
		!(value instanceof Uint8Array)
	) {
		return value as Attrs;
	}
	return null;
}

function eqLoroTextNodes(obj: LoroText, nodes: Node[]) {
	const delta = obj.toDelta();
	return (
		delta.length === nodes.length &&
		delta.every(
			(delta, i) =>
				delta.insert === nodes[i].text &&
				Object.keys(delta.attributes || {}).length === nodes[i].marks.length &&
				nodes[i].marks.every((mark) => {
					const attrs = valueToAttrs((delta.attributes || {})[mark.type.name]);
					return attrs != null && eqAttrs(attrs, mark.attrs);
				})
		)
	);
}

// TODO: extract code about equality into a single file
/**
 * Whether the loro object is equal to the node.
 */
function eqLoroObjNode(obj: LoroType, node: Node | Node[]): boolean {
	if (obj instanceof LoroMap) {
		if (Array.isArray(node) || !eqNodeName(obj, node)) {
			return false;
		}

		const loroChildren = getLoroMapChildren(obj);
		const normalizedContent = normalizeNodeContent(node);
		return (
			loroChildren.length === normalizedContent.length &&
			eqAttrs(getLoroMapAttributes(obj).toJSON(), node.attrs) &&
			normalizedContent.every((childNode, i) => eqLoroObjNode(loroChildren.get(i)!, childNode))
		);
	}

	return obj instanceof LoroText && Array.isArray(node) && eqLoroTextNodes(obj, node);
}

function eqAttrs(attrs1: Attrs, attrs2: Attrs) {
	const keys = Object.keys(attrs1).filter((key) => attrs1[key] !== null);
	let eq = keys.length === Object.keys(attrs2).filter((key) => attrs2[key] !== null).length;
	for (let i = 0; eq && i < keys.length; i++) {
		const key = keys[i];
		const l = attrs1[key];
		const r = attrs2[key];
		eq =
			l === r ||
			(typeof l === 'object' && l !== null && typeof r === 'object' && r !== null && eqAttrs(l, r));
	}
	return eq;
}

function eqNodeName(obj: LoroMap, node: Node | Node[]): boolean {
	return !Array.isArray(node) && obj.get('nodeName') === node.type.name;
}

/**
 * Checks if two nodes (or arrays of nodes) are equal.
 * - If both are the same object, returns true.
 * - If both are single nodes, uses their .eq() method.
 * - If both are arrays, checks that they have the same length and each corresponding node is equal.
 */
function eqMappedNode(mapped: Node | Node[] | undefined, node: Node | Node[] | undefined): boolean {
	// If both are the same reference, they are equal
	if (mapped === node) {
		return true;
	}

	// If both are single nodes (not arrays), compare using .eq()
	if (!Array.isArray(mapped) && !Array.isArray(node) && node) {
		return mapped?.eq(node) ?? false;
	}

	// If both are arrays, check length and each element
	if (Array.isArray(mapped) && Array.isArray(node)) {
		if (mapped.length !== node.length) {
			return false;
		}
		for (let i = 0; i < mapped.length; i++) {
			if (!node[i].eq(mapped[i])) {
				return false;
			}
		}
		return true;
	}

	// Otherwise, not equal
	return false;
}

function normalizeNodeContent(node: Node): (Node | Node[])[] {
	const res: (Node | Node[])[] = [];
	let textNodes: Node[] | null = null;

	node.content.forEach((node) => {
		if (node.isText) {
			if (textNodes == null) {
				textNodes = [];
				res.push(textNodes);
			}
			textNodes.push(node);
		} else {
			res.push(node);
			textNodes = null;
		}
	});

	return res;
}

function computeChildEqualityFactor(
	obj: LoroNode,
	node: Node,
	mapping: LoroNodeMapping
): {
	factor: number;
	foundMappedChild: boolean;
} {
	const loroChildren = getLoroMapChildren(obj);
	const loroChildLength = loroChildren.length;

	const nodeChildren = normalizeNodeContent(node);
	const nodeChildLength = nodeChildren.length;

	const minLength = Math.min(loroChildLength, nodeChildLength);
	let left = 0;
	let right = 0;

	let foundMappedChild = false;
	for (; left < minLength; left++) {
		const leftLoro = loroChildren.get(left);
		const leftNode = nodeChildren[left];
		if (
			eqMappedNode(
				leftLoro != null && isContainer(leftLoro) ? mapping.get(leftLoro.id) : undefined,
				leftNode
			)
		) {
			foundMappedChild = true; // good match!
		} else if (leftLoro == null || leftNode == null || !eqLoroObjNode(leftLoro, leftNode)) {
			break;
		}
	}
	for (; left + right < minLength; right++) {
		const rightLoro = loroChildren.get(loroChildLength - right - 1);
		const rightNode = nodeChildren[nodeChildLength - right - 1];
		if (
			eqMappedNode(
				rightLoro != null && isContainer(rightLoro) ? mapping.get(rightLoro.id) : undefined,
				rightNode
			)
		) {
			foundMappedChild = true; // good match!
		} else if (rightLoro == null || rightNode == null || !eqLoroObjNode(rightLoro, rightNode)) {
			break;
		}
	}
	return {
		factor: left + right,
		foundMappedChild
	};
}

export function createLoroMap(
	parentList: LoroChildrenListType,
	pos: number | null,
	node: Node,
	mapping: LoroNodeMapping
): LoroMap {
	const obj = parentList
		.insertContainer(pos ?? parentList.length, new LoroMap())
		.getAttached()! as LoroNode;

	obj.set('nodeName', node.type.name);

	const attrs = getLoroMapAttributes(obj);
	for (const [key, value] of Object.entries(node.attrs)) {
		if (value !== null) {
			attrs.set(key, value);
		}
	}

	const children = getLoroMapChildren(obj);
	normalizeNodeContent(node).forEach((child) => createLoroChild(children, null, child, mapping));

	WEAK_NODE_TO_LORO_CONTAINER_MAPPING.set(node, obj.id);
	mapping.set(obj.id, node);
	return obj;
}

export function updateLoroMap(obj: LoroNode, node: Node, mapping: LoroNodeMapping) {
	mapping.set(obj.id, node);
	WEAK_NODE_TO_LORO_CONTAINER_MAPPING.set(node, obj.id);

	if (!eqNodeName(obj, node)) {
		obj.set('nodeName', node.type.name);
	}

	updateLoroMapAttributes(obj, node, mapping);
	updateLoroMapChildren(obj, node, mapping);
}

export function getLoroMapAttributes(obj: LoroMap): LoroMap<{ [key: string]: string }> {
	return obj.getOrCreateContainer(ATTRIBUTES_KEY, new LoroMap());
}

export function updateLoroMapAttributes(obj: LoroMap, node: Node, _mapping: LoroNodeMapping): void {
	void _mapping;
	const attrs = getLoroMapAttributes(obj);
	const keys = new Set(attrs.keys());

	const pAttrs = node.attrs;
	for (const [key, value] of Object.entries(pAttrs)) {
		if (value !== null) {
			if (!equalityDeep(attrs.get(key), value)) {
				attrs.set(key, value);
			}
		} else {
			attrs.delete(key);
		}
		keys.delete(key);
	}

	// remove all keys that are no longer in pAttrs
	for (const key of keys) {
		attrs.delete(key);
	}
}

export function getLoroMapChildren(obj: LoroNode): LoroChildrenListType {
	return obj.getOrCreateContainer(CHILDREN_KEY, new LoroList());
}

export function updateLoroMapChildren(obj: LoroNode, node: Node, mapping: LoroNodeMapping): void {
	const structureDoc = structuredRoot(obj, mapping);
	const writer = structureDoc
		? structuredWriter(
				structureDoc,
				node.content.content.some((child) =>
					['image', 'attachment', 'childPage'].includes(child.type.name)
				),
				takePrecomputedEntries(mapping)
			)
		: null;
	const loroChildren = writer?.list ?? getLoroMapChildren(obj);
	// Create excluded storage carriers first; existing text edits must not be split by an
	// excluded-origin commit, which would break their native Undo intent group.
	const deferred: (() => void)[] = [];
	const updateExisting = (map: LoroNode, child: Node) => {
		if (writer) deferred.push(() => updateLoroMap(map, child, mapping));
		else updateLoroMap(map, child, mapping);
	};
	const loroChildLength = loroChildren.length;

	const nodeChildren = normalizeNodeContent(node);
	const nodeChildLength = nodeChildren.length;

	// A freshly copied block can be value-equal to an existing block that still occurs later
	// in the PM document. That existing node reserves its carrier; prefix equality must not
	// steal its identity for the clone and create a replacement at the source position.
	const currentBlockIds = new Set(
		writer
			? loroChildren
					.toArray()
					.filter(isContainer)
					.map((block) => block.id)
			: []
	);
	const reservedOwner = new Map<ContainerID, Node | 'multiple'>();
	if (writer) {
		for (const child of nodeChildren) {
			if (Array.isArray(child)) continue;
			const id = WEAK_NODE_TO_LORO_CONTAINER_MAPPING.get(child);
			if (!id) continue;
			const existing = reservedOwner.get(id);
			if (existing === undefined) reservedOwner.set(id, child);
			else if (existing !== child) reservedOwner.set(id, 'multiple');
		}
	}
	const reservedForOther = (obj: unknown, candidate: Node | Node[]) => {
		if (!writer || !(obj instanceof LoroMap) || Array.isArray(candidate)) return false;
		const candidateId = WEAK_NODE_TO_LORO_CONTAINER_MAPPING.get(candidate);
		if (candidateId && candidateId !== obj.id && currentBlockIds.has(candidateId)) return true;
		const owner = reservedOwner.get(obj.id);
		return owner !== undefined && owner !== candidate;
	};
	const minLength = Math.min(nodeChildLength, loroChildLength);
	let left = 0;
	let right = 0;

	// find number of matching elements from left
	for (; left < minLength; left++) {
		const leftLoro = loroChildren.get(left);
		const leftNode = nodeChildren[left];
		if (leftLoro == null || leftNode == null) {
			break;
		}

		if (reservedForOther(leftLoro, leftNode)) break;
		if (isContainer(leftLoro) && mapping.get(leftLoro.id) !== leftNode) {
			if (eqMappedNode(mapping.get(leftLoro.id), leftNode) || eqLoroObjNode(leftLoro, leftNode)) {
				// We need to refresh all the mappings under this node
				if (!Array.isArray(leftNode)) {
					updateExisting(leftLoro as LoroNode, leftNode as Node);
				}
			} else {
				break;
			}
		}
	}

	// find number of matching elements from right
	for (; right + left < minLength; right++) {
		const rightLoro = loroChildren.get(loroChildLength - right - 1);
		const rightNode = nodeChildren[nodeChildLength - right - 1];
		if (rightLoro == null || rightNode == null) {
			break;
		}

		if (reservedForOther(rightLoro, rightNode)) break;
		if (isContainer(rightLoro) && mapping.get(rightLoro.id) !== rightNode) {
			if (
				eqMappedNode(mapping.get(rightLoro.id), rightNode) ||
				eqLoroObjNode(rightLoro, rightNode)
			) {
				// We need to refresh all the mappings under this node
				if (!Array.isArray(rightNode)) {
					updateExisting(rightLoro as LoroNode, rightNode as Node);
				}
			} else {
				break;
			}
		}
	}

	// try to compare and update
	while (loroChildLength - left - right > 0 && nodeChildLength - left - right > 0) {
		const leftLoro = loroChildren.get(left);
		const leftNode = nodeChildren[left];
		const rightLoro = loroChildren.get(loroChildLength - right - 1);
		const rightNode = nodeChildren[nodeChildLength - right - 1];

		if (leftLoro instanceof LoroText && Array.isArray(leftNode)) {
			if (!eqLoroTextNodes(leftLoro, leftNode)) {
				updateLoroText(leftLoro, leftNode, mapping);
			}
			left += 1;
		} else {
			let updateLeft =
				leftLoro instanceof LoroMap &&
				!reservedForOther(leftLoro, leftNode) &&
				(eqNodeName(leftLoro, leftNode) || (!!writer && !Array.isArray(leftNode)));
			let updateRight =
				rightLoro instanceof LoroMap &&
				!reservedForOther(rightLoro, rightNode) &&
				(eqNodeName(rightLoro, rightNode) || (!!writer && !Array.isArray(rightNode)));

			if (updateLeft && updateRight) {
				// decide which which element to update
				const leftEquality = computeChildEqualityFactor(
					leftLoro as LoroNode,
					leftNode as Node,
					mapping
				);
				const rightEquality = computeChildEqualityFactor(
					rightLoro as LoroNode,
					rightNode as Node,
					mapping
				);

				if (leftEquality.foundMappedChild && !rightEquality.foundMappedChild) {
					updateRight = false;
				} else if (rightEquality.foundMappedChild && !leftEquality.foundMappedChild) {
					updateLeft = false;
				} else if (leftEquality.factor < rightEquality.factor) {
					updateLeft = false;
				} else {
					updateRight = false;
				}
			}

			if (updateLeft) {
				updateExisting(leftLoro as LoroNode, leftNode as Node);
				left += 1;
			} else if (updateRight) {
				updateExisting(rightLoro as LoroNode, rightNode as Node);
				right += 1;
			} else {
				// recreate the element at left
				const child = loroChildren.get(left);
				if (isContainer(child)) {
					mapping.delete(child.id);
				}
				loroChildren.delete(left, 1);
				createLoroChild(loroChildren, left, leftNode, mapping);
				left += 1;
			}
		}
	}

	const loroDelLength = loroChildLength - left - right;
	if (loroChildLength === 1 && nodeChildLength === 0 && loroChildren.get(0) instanceof LoroText) {
		// Only delete the content of the LoroText to retain remote changes on the same LoroText object
		// Otherwise, the LoroText object will be deleted and all the concurrent edits to the same LoroText object will be lost
		const loroText = loroChildren.get(0) as LoroText;
		mapping.delete(loroText.id);
		loroText.delete(0, loroText.length);
	} else if (loroDelLength > 0) {
		loroChildren
			.toArray()
			.slice(left, left + loroDelLength)
			.filter(isContainer)
			.forEach((type) => mapping.delete((type as LoroContainer).id));
		loroChildren.delete(left, loroDelLength);
	}

	if (left + right < nodeChildLength) {
		nodeChildren
			.slice(left, nodeChildLength - right)
			.forEach((nodeChild, i) => createLoroChild(loroChildren, left + i, nodeChild, mapping));
	}
	writer?.beforeUserWrites();
	for (const write of deferred) write();
	writer?.finish(
		nodeChildren.map((child) => (Array.isArray(child) ? 0 : Number(child.attrs.indent) || 0))
	);
}

export function clearChangedNodes(
	doc: LoroDocType,
	event: LoroEventBatch,
	mapping: LoroNodeMapping
) {
	for (const e of event.events) {
		const obj = doc.getContainerById(e.target);
		mapping.delete(obj!.id);

		let parentObj = obj!.parent();
		while (parentObj) {
			mapping.delete(parentObj!.id);
			parentObj = parentObj!.parent();
		}
	}
}

/**
 * Set a text selection between the given anchor and head positions. This
 * function will ignore out-of-bounds positions, and find a valid selection near
 * the given positions.
 */
export function safeSetSelection(view: EditorView, anchor: number, head?: number): void {
	const doc = view.state.doc;
	const docSize = doc.content.size;
	if (anchor < 0 || anchor > docSize || (head != null && (head < 0 || head > docSize))) {
		return;
	}

	const $anchor = doc.resolve(anchor);
	const $head = head != null ? doc.resolve(head) : undefined;

	const selection = TextSelection.between($anchor, $head || $anchor);
	view.dispatch(view.state.tr.setSelection(selection));
}
