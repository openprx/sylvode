/**
 * Where an error goes while a dialog is open. Every open dialog registers a sink; the page-level
 * feedback (`surface/feedback`) hands the message to the topmost one instead of the page's tip
 * slot, which sits behind the scrim. A dialog that has no sink open leaves feedback on the page.
 */

export type DialogFeedbackTone = 'danger' | 'warning';

export interface DialogFeedbackSink {
	show: (message: string, tone: DialogFeedbackTone) => void;
}

const stack: DialogFeedbackSink[] = [];

/** Registers an open dialog; returns the function that removes it. Safe to call twice. */
export function registerDialogFeedback(sink: DialogFeedbackSink): () => void {
	stack.push(sink);
	return () => {
		const index = stack.indexOf(sink);
		if (index >= 0) stack.splice(index, 1);
	};
}

/** The sink of the topmost open dialog, or `null` when no dialog is open. */
export function topDialogFeedback(): DialogFeedbackSink | null {
	return stack[stack.length - 1] ?? null;
}
