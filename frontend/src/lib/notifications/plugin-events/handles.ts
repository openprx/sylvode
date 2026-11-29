import type { RecordEvent } from './types';

// Each registry lives for one leader's (user, workspace) scope.
export class Handles {
	private entries = new Map<string, { frame: symbol; event: RecordEvent; expires: number }>();
	constructor(private now = Date.now) {}
	issue(frame: symbol, event: RecordEvent) {
		const now = this.now();
		for (const [key, item] of this.entries) {
			if (item.expires > now) break;
			this.entries.delete(key);
		}
		if (this.entries.size >= 64) this.entries.delete(this.entries.keys().next().value!);
		const random = crypto.getRandomValues(new Uint8Array(16));
		const handle =
			'h_' +
			btoa(String.fromCharCode(...random))
				.replaceAll('+', '-')
				.replaceAll('/', '_')
				.slice(0, 22);
		this.entries.set(handle, { frame, event, expires: now + 60000 });
		return handle;
	}
	consume(frame: symbol, key: unknown) {
		if (typeof key !== 'string') return;
		const item = this.entries.get(key);
		if (!item || item.frame !== frame) return;
		this.entries.delete(key);
		if (item.expires > this.now()) return item.event;
	}
	retire(frame: symbol) {
		for (const [key, item] of this.entries) if (item.frame === frame) this.entries.delete(key);
	}
}
