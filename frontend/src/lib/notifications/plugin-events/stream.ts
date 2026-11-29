import { apiClient } from '../../api/client';
import { workspaceBase } from './api';

// SSE fields can cross TCP chunks and CR/LF can be split between chunks.
export async function readEvents(
	body: ReadableStream<Uint8Array>,
	receive: (name: string, data: unknown) => boolean
) {
	const reader = body.getReader();
	const decoder = new TextDecoder();
	let buffer = '',
		name = '',
		data: string[] = [];
	try {
		for (;;) {
			const part = await reader.read();
			if (part.done) return;
			buffer += decoder.decode(part.value, { stream: true });
			let end: number;
			while ((end = buffer.indexOf('\n')) >= 0) {
				const line = buffer.slice(0, end).replace(/\r$/, '');
				buffer = buffer.slice(end + 1);
				if (!line) {
					if (data.length && !receive(name, JSON.parse(data.join('\n')))) return;
					name = '';
					data = [];
					continue;
				}
				if (line.startsWith('event:')) name = line.slice(6).trim();
				if (line.startsWith('data:')) {
					data.push(line.slice(5).trimStart());
					if (data.length > 64 || data.join('').length > 65536) throw Error('SSE event too large');
				}
			}
			if (buffer.length > 65536) throw Error('SSE line too large');
		}
	} finally {
		await reader.cancel().catch(() => {});
		reader.releaseLock();
	}
}
function wait(ms: number, signal: AbortSignal) {
	return new Promise<void>((resolve) => {
		if (signal.aborted) {
			resolve();
			return;
		}
		function done() {
			clearTimeout(timer);
			signal.removeEventListener('abort', done);
			resolve();
		}
		const timer = setTimeout(done, ms);
		signal.addEventListener('abort', done, { once: true });
	});
}
export async function stream(
	ws: string,
	signal: AbortSignal,
	handlers: {
		connected: () => void;
		pause: () => void;
		event: (name: string, data: unknown) => void;
		revoked: () => void;
	}
) {
	let backoff = 1000;
	while (!signal.aborted) {
		let refresh = false,
			revoked = false,
			retry = backoff;
		try {
			const token = apiClient.getToken();
			const response = await fetch(
				(import.meta.env.VITE_API_BASE_URL ?? '') + workspaceBase(ws) + '/plugin-events/stream',
				{
					credentials: 'include',
					signal,
					headers: {
						Accept: 'text/event-stream',
						...(token ? { Authorization: 'Bearer ' + token } : {})
					}
				}
			);
			if (signal.aborted) return;
			if (!response.ok) await response.body?.cancel();
			if (response.status === 403) revoked = true;
			else if (response.status === 401) refresh = true;
			else if (response.status === 429)
				retry = Math.max(retry, 1000 * (Number(response.headers.get('Retry-After')) || 1));
			else if (
				response.ok &&
				response.body &&
				response.headers.get('Content-Type')?.startsWith('text/event-stream')
			) {
				handlers.connected();
				await readEvents(response.body, (name, data) => {
					if (signal.aborted) return false;
					if (name === 'revoked') {
						revoked = true;
						return false;
					}
					if (name === 'reauth') {
						refresh = true;
						return false;
					}
					if (name === 'lagged') return false;
					retry = backoff = 1000;
					handlers.event(name, data);
					return true;
				});
			} else await response.body?.cancel();
		} catch {
			/* A disconnected stream resumes with discovery and no backfill. */
		}
		if (signal.aborted) return;
		handlers.pause();
		if (revoked || (refresh && (await apiClient.refreshAccessToken()) === 'denied')) {
			handlers.revoked();
			return;
		}
		await wait(retry, signal);
		backoff = Math.min(30000, backoff * 2);
	}
}
