// Pure helpers for quoting selected text into a Markdown comment popover.

const MAX_QUOTE_CHARS = 1200;
const WORD_CHAR = /[\p{L}\p{N}_]/u;
const MENTION_BODY_CHAR = /[^\s@`.,;:!?()[\]{}<>，。；：！？（）【】《》、"']/u;

/**
 * Wraps bare `@handle` tokens outside inline backtick spans in inline code (`@handle`),
 * so quoting a comment that mentions a bot or teammate never triggers a new mention on submit.
 */
export function sanitizeQuotedMentions(input: string): string {
	if (!input.includes('@')) return input;

	let out = '';
	let i = 0;
	while (i < input.length) {
		// Preserve existing inline backtick spans verbatim.
		if (input.charAt(i) === '`') {
			let ticks = 0;
			while (i + ticks < input.length && input.charAt(i + ticks) === '`') {
				ticks += 1;
			}
			const fence = '`'.repeat(ticks);
			const close = input.indexOf(fence, i + ticks);
			if (close !== -1) {
				out += input.slice(i, close + ticks);
				i = close + ticks;
				continue;
			}
			out += fence;
			i += ticks;
			continue;
		}

		if (input.charAt(i) === '@' && !(i > 0 && WORD_CHAR.test(input.charAt(i - 1)))) {
			let end = i + 1;
			while (end < input.length && MENTION_BODY_CHAR.test(input.charAt(end))) {
				end += 1;
			}
			if (end > i + 1) {
				out += `\`${input.slice(i, end)}\``;
				i = end;
				continue;
			}
		}

		out += input.charAt(i);
		i += 1;
	}

	return out;
}

/**
 * Formats selected text into a sanitized Markdown blockquote with an optional bold author prefix.
 */
export function formatQuotedBlock(quote: string, authorLabel?: string | null): string {
	let normalized = quote.replace(/\r\n?/g, '\n').trim();
	if (!normalized) return '';
	if (normalized.length > MAX_QUOTE_CHARS) {
		normalized = `${normalized.slice(0, MAX_QUOTE_CHARS).trimEnd()}…`;
	}

	const lines = normalized
		.split('\n')
		.map((line) => line.trim())
		.filter((line) => line.length > 0)
		.map((line) => sanitizeQuotedMentions(line));

	if (lines.length === 0) return '';

	const cleanAuthor = authorLabel?.replace(/[\r\n*`]+/g, ' ').trim();
	if (cleanAuthor) {
		lines[0] = `**${cleanAuthor}**：${lines[0]}`;
	}

	return lines.map((line) => `> ${line}`).join('\n');
}

export interface ComposeQuotedCommentOptions {
	quote: string;
	authorLabel?: string | null;
	body: string;
	/** Display name to prepend as `@<name> ` when the author-mention chip is toggled on. */
	mentionAuthorName?: string | null;
}

/**
 * Builds the final Markdown payload for a quoted comment.
 */
export function composeQuotedComment(options: ComposeQuotedCommentOptions): string {
	const quoteBlock = formatQuotedBlock(options.quote, options.authorLabel);
	let body = options.body.trim();

	const mentionName = options.mentionAuthorName?.trim();
	if (mentionName) {
		const token = `@${mentionName}`;
		if (!body.toLowerCase().includes(token.toLowerCase())) {
			body = body ? `${token} ${body}` : `${token} `;
		}
	}

	if (!quoteBlock) return body;
	if (!body) return quoteBlock;
	return `${quoteBlock}\n\n${body}`;
}

export interface PopoverPositionInput {
	anchorX: number;
	anchorY: number;
	width: number;
	height: number;
	viewportWidth: number;
	viewportHeight: number;
	margin?: number;
	offsetY?: number;
}

/**
 * Clamps a fixed-position menu or popover within the viewport, flipping above the anchor
 * when there is not enough room below.
 */
export function clampPopoverPosition(input: PopoverPositionInput): { left: number; top: number } {
	const margin = input.margin ?? 12;
	const offsetY = input.offsetY ?? 6;

	const maxLeft = Math.max(margin, input.viewportWidth - input.width - margin);
	const left = Math.min(Math.max(input.anchorX, margin), maxLeft);

	const spaceBelow = input.viewportHeight - (input.anchorY + offsetY) - margin;
	const spaceAbove = input.anchorY - offsetY - margin;

	let top: number;
	if (spaceBelow >= input.height || spaceBelow >= spaceAbove) {
		top = input.anchorY + offsetY;
	} else {
		top = input.anchorY - offsetY - input.height;
	}

	const maxTop = Math.max(margin, input.viewportHeight - input.height - margin);
	top = Math.min(Math.max(top, margin), maxTop);

	return { left: Math.round(left), top: Math.round(top) };
}

/**
 * Returns the trimmed selected text if and only if the current browser selection is non-empty
 * and wholly contained within `container`.
 */
export function extractSelectionInElement(
	container: HTMLElement | null,
	selection: Selection | null
): string | null {
	if (!container || !selection || selection.isCollapsed || selection.rangeCount === 0) {
		return null;
	}

	const anchorNode = selection.anchorNode;
	const focusNode = selection.focusNode;
	if (!anchorNode || !focusNode) return null;
	if (!container.contains(anchorNode) || !container.contains(focusNode)) {
		return null;
	}

	const text = selection.toString().trim();
	return text.length > 0 ? text : null;
}
