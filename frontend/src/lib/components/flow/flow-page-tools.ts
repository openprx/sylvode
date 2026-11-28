/**
 * The page tools that belong to the open canvas (find, outline). The canvas owns their state and
 * panels; the page toolbar renders their buttons and reports the button elements back, so focus
 * returns to the control that opened a panel.
 */
export interface FlowCanvasTools {
	readonly objectId: string;
	readonly ready: boolean;
	readonly findOpen: boolean;
	readonly hasOutline: boolean;
	readonly outlineOpen: boolean;
	toggleFind(): void;
	toggleOutline(): void;
	/** The page toolbar element, so the canvas treats clicks and Escape inside it as its own. */
	setToolbar(node: HTMLElement | null): void;
	setButton(kind: 'find' | 'outline', node: HTMLElement | null): void;
}
