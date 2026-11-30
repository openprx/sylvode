import { tuple, type RecordEvent, type EventTuple } from './types';

type NoticeEvent = EventTuple &
	Pick<RecordEvent, 'id' | 'kind' | 'sound' | 'subscription' | 'read'>;

// Each registry lives for one leader's (user, workspace) scope.
export class Handles {
	private entries = new Map<string, { frame: symbol; event: NoticeEvent; expires: number }>();
	constructor(private now = Date.now) {}
	prune() {
		const now = this.now();
		for (const [key, item] of this.entries) {
			if (item.expires <= now) this.entries.delete(key);
		}
	}
	issue(frame: symbol, event: RecordEvent) {
		this.prune();
		if (this.entries.size >= 64) this.entries.delete(this.entries.keys().next().value!);
		const random = crypto.getRandomValues(new Uint8Array(16));
		const handle =
			'h_' +
			btoa(String.fromCharCode(...random))
				.replaceAll('+', '-')
				.replaceAll('/', '_')
				.slice(0, 22);
		const { id, kind, sound, subscription, read } = event;
		this.entries.set(handle, {
			frame,
			event: { ...tuple(event), id, kind, sound, subscription, read },
			expires: this.now() + 60000
		});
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
