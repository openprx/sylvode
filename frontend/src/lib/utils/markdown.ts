function escapeHtml(input: string): string {
	return input
		.replaceAll('&', '&amp;')
		.replaceAll('<', '&lt;')
		.replaceAll('>', '&gt;')
		.replaceAll('"', '&quot;')
		.replaceAll("'", '&#39;');
}

function renderInline(input: string): string {
	let text = escapeHtml(input);
	text = text.replace(
		/!\[([^\]]*)\]\(((?:https?:\/\/|\/(?!\/))[^\s)]+)\)/g,
		'<img src="$2" alt="$1" />'
	);
	text = text.replace(/`([^`]+)`/g, '<code>$1</code>');
	text = text.replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>');
	text = text.replace(/\*([^*]+)\*/g, '<em>$1</em>');
	text = text.replace(
		/\[([^\]]+)\]\(((?:https?:\/\/|\/(?!\/))[^\s)]+)\)/g,
		'<a href="$2" target="_blank" rel="noopener noreferrer">$1</a>'
	);
	return text;
}

export function renderMarkdown(content: string): string {
	const source = content.trim();
	if (!source) {
		return '';
	}

	const lines = source.split(/\r?\n/);
	const output: string[] = [];
	let inCodeBlock = false;
	let listItems: string[] = [];
	let quoteLines: string[] = [];

	function flushList() {
		if (listItems.length === 0) {
			return;
		}
		output.push(`<ul>${listItems.join('')}</ul>`);
		listItems = [];
	}

	function flushQuote() {
		if (quoteLines.length === 0) {
			return;
		}
		output.push(`<blockquote>${quoteLines.join('')}</blockquote>`);
		quoteLines = [];
	}

	for (const rawLine of lines) {
		const line = rawLine.trimEnd();

		if (line.startsWith('```')) {
			flushList();
			flushQuote();
			if (inCodeBlock) {
				output.push('</code></pre>');
				inCodeBlock = false;
			} else {
				output.push('<pre><code>');
				inCodeBlock = true;
			}
			continue;
		}

		if (inCodeBlock) {
			output.push(`${escapeHtml(rawLine)}\n`);
			continue;
		}

		if (!line.trim()) {
			flushList();
			flushQuote();
			continue;
		}

		const quote = line.match(/^>\s?(.*)$/);
		if (quote) {
			flushList();
			const body = quote[1].trim();
			if (body) {
				quoteLines.push(`<p>${renderInline(body)}</p>`);
			}
			continue;
		}

		const heading = line.match(/^(#{1,3})\s+(.+)$/);
		if (heading) {
			flushList();
			flushQuote();
			const level = heading[1].length;
			output.push(`<h${level}>${renderInline(heading[2])}</h${level}>`);
			continue;
		}

		const list = line.match(/^[-*]\s+(.+)$/);
		if (list) {
			flushQuote();
			listItems.push(`<li>${renderInline(list[1])}</li>`);
			continue;
		}

		flushList();
		flushQuote();
		output.push(`<p>${renderInline(line)}</p>`);
	}

	flushList();
	flushQuote();

	if (inCodeBlock) {
		output.push('</code></pre>');
	}

	return output.join('');
}
