/**
 * The page tools that belong to the open canvas (add content, find, outline). The canvas owns
 * their state and panels; the page toolbar renders their buttons and reports the button elements
 * back, so focus returns to the control that opened a panel.
 */
export interface FlowCanvasTools {
	readonly objectId: string;
	readonly ready: boolean;
	readonly findOpen: boolean;
	readonly hasOutline: boolean;
	readonly outlineOpen: boolean;
	/** Append-at-end is available: the editor is mounted and the page is editable. */
	readonly canAdd: boolean;
	/** The append-at-end catalogue is open. */
	readonly addOpen: boolean;
	readonly recoveringEdits: boolean;
	toggleFind(): void;
	toggleOutline(): void;
	/** Opens the catalogue that appends a block at the end of the page, anchored to `anchor`. */
	toggleAdd(anchor: HTMLElement): void;
	/** The page toolbar element, so the canvas treats clicks and Escape inside it as its own. */
	setToolbar(node: HTMLElement | null): void;
	setButton(kind: 'find' | 'outline', node: HTMLElement | null): void;
}

/**
 * Chromium matches `:focus-visible` for pointer focus on text fields and contenteditable, so the
 * title and the body track Tab separately and suppress the token ring after a pointer.
 */
let keyboardModality = false;

export function noteTabKey(event: KeyboardEvent): void {
	if (event.key === 'Tab') keyboardModality = true;
}

export function notePointerModality(): void {
	keyboardModality = false;
}

export function focusFromKeyboard(): boolean {
	return keyboardModality;
}
