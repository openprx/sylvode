import type { HostTransportResult } from '../../plugins/host-methods';
import { Handles } from './handles';
import {
	bindingKey,
	matches,
	tones,
	tuple,
	type Binding,
	type Check,
	type EventTuple,
	type RecordEvent,
	type Tone
} from './types';

type Sender = (name: 'reset' | 'record_event', data: unknown) => void;
export interface BackgroundFrame {
	id: symbol;
	binding: Binding;
	read: (operation: () => Promise<HostTransportResult>) => Promise<HostTransportResult>;
	ready: (send: Sender) => void;
	close: () => void;
	notify: (params: Record<string, unknown>) => Promise<HostTransportResult>;
}
export interface Notice {
	id: string;
	tuple: EventTuple;
	label: string;
	template: { en: string; zh?: string };
	more: boolean;
	tone: Tone | null;
}
interface Frame {
	host: BackgroundFrame;
	send?: Sender;
	last: number;
	busy: boolean;
}
interface Options {
	current: () => boolean;
	check: (item: EventTuple) => Promise<Check>;
	frames: (frames: BackgroundFrame[]) => void;
	display: (notice: Notice, answer: Extract<Check, { allowed: true }>) => void;
	now?: () => number;
}

const active = (items: Binding[]) =>
	items.filter(
		(b) =>
			!b.preference.hidden &&
			b.contribution.kind === 'background' &&
			b.contribution.slot === 'workspace.background'
	);
// Every field of every active binding, in key order: any difference counts as a change.
const authorizationOf = (items: Binding[]) =>
	JSON.stringify(
		active(items)
			.map((b) => [bindingKey(b), b] as const)
			.sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
	);

export class BackgroundRuntime {
	private bindings = new Map<string, Binding>();
	private frames = new Map<string, Frame>();
	private queues = new Map<string, RecordEvent[]>();
	private resets = new Set<string>();
	private handles: Handles;
	private rates = new Map<string, { shown: number[]; moreUntil: number }>();
	private paused = true;
	private epoch = 0;
	private authorization = '';
	private now: () => number;
	constructor(private options: Options) {
		this.now = options.now ?? Date.now;
		this.handles = new Handles(this.now);
	}
	get mounted() {
		return this.frames.size > 0;
	}
	private publish() {
		this.options.frames([...this.frames.values()].map((f) => f.host));
	}
	pause(reset = false) {
		this.epoch++;
		this.paused = true;
		for (const f of this.frames.values()) this.handles.retire(f.host.id);
		if (reset) for (const k of this.frames.keys()) this.resets.add(k);
	}
	applyDiscovery(
		ws: string,
		reply: { code: number; data: { workspace_id: string; items: Binding[] } | null },
		tabs: { invalidate(): void; revoked(): void }
	) {
		if (reply.code !== 0 || reply.data?.workspace_id !== ws) {
			this.dispose();
			if (reply.code === 401 || reply.code === 403) tabs.revoked();
			else tabs.invalidate();
			return false;
		}
		this.resume(reply.data.items);
		return true;
	}
	/**
	 * Whether a routine safety rediscovery returned exactly the authorization this runtime runs
	 * on. Then nothing needs pausing: notices, frames and handles stay as they are.
	 */
	unchanged(
		ws: string,
		reply: { code: number; data: { workspace_id: string; items: Binding[] } | null }
	) {
		return (
			!this.paused &&
			this.options.current() &&
			reply.code === 0 &&
			reply.data?.workspace_id === ws &&
			authorizationOf(reply.data.items) === this.authorization
		);
	}
	resume(items: Binding[]) {
		if (!this.options.current()) return;
		this.bindings = new Map(active(items).map((b) => [bindingKey(b), b]));
		this.authorization = authorizationOf(items);
		for (const key of this.rates.keys()) if (!this.bindings.has(key)) this.rates.delete(key);
		for (const [key, frame] of this.frames) {
			const next = this.bindings.get(key),
				old = frame.host.binding;
			if (
				!next ||
				next.package_id !== old.package_id ||
				next.generation !== old.generation ||
				next.web_sha256 !== old.web_sha256 ||
				next.package_sha256 !== old.package_sha256 ||
				next.contribution.id !== old.contribution.id ||
				next.grants.length !== old.grants.length ||
				!next.grants.every((g) => old.grants.includes(g))
			)
				this.retire(key);
		}
		for (const [key, q] of this.queues) {
			const b = this.bindings.get(key),
				keep = b ? q.filter((event) => matches(b, event)) : [];
			if (keep.length) this.queues.set(key, keep);
			else this.queues.delete(key);
		}
		this.paused = false;
		this.pump();
	}
	receive(event: RecordEvent) {
		if (!this.options.current()) return;
		const key = bindingKey(event),
			binding = this.bindings.get(key);
		if (!this.paused && (!binding || !matches(binding, event))) return;
		const q = this.queues.get(key) ?? [];
		if ([...this.queues.values()].reduce((n, items) => n + items.length, 0) >= 16) {
			this.queues.clear();
			for (const k of this.frames.keys()) this.resets.add(k);
			this.pump();
			return;
		}
		q.push(event);
		this.queues.set(key, q);
		this.pump();
	}
	private retire(key: string) {
		const frame = this.frames.get(key);
		if (!frame) return;
		this.handles.retire(frame.host.id);
		this.frames.delete(key);
		this.resets.delete(key);
		this.publish();
	}
	sweep() {
		this.handles.prune();
		const now = this.now();
		for (const [key, frame] of this.frames) if (frame.last <= now - 600000) this.retire(key);
		for (const [key, rate] of this.rates)
			if (rate.shown.every((t) => t <= now - 10000) && rate.moreUntil <= now)
				this.rates.delete(key);
		this.pump();
	}
	suspendFrames() {
		for (const key of this.frames.keys()) this.retire(key);
	}
	invalidate(project: string, key: string, generation: number) {
		const k = bindingKey({ project_id: project, key });
		const frame = this.frames.get(k);
		if (frame && frame.host.binding.generation !== generation) this.retire(k);
	}
	dispose() {
		this.pause();
		this.authorization = '';
		this.queues.clear();
		this.resets.clear();
		this.bindings.clear();
		this.rates.clear();
		for (const key of this.frames.keys()) this.retire(key);
	}
	private pump() {
		if (this.paused || !this.options.current()) return;
		for (const key of new Set([...this.resets, ...this.queues.keys()])) {
			const binding = this.bindings.get(key);
			if (!binding) {
				this.resets.delete(key);
				continue;
			}
			let frame = this.frames.get(key);
			if (!frame) {
				if ([...this.frames.values()].filter((f) => !f.send).length >= 2) continue;
				if (this.frames.size >= 4) {
					const oldest = [...this.frames.entries()]
						.filter(([k, f]) => f.send && !f.busy && !this.queues.has(k))
						.sort((a, b) => a[1].last - b[1].last)[0];
					if (!oldest) continue;
					this.retire(oldest[0]);
				}
				const id = Symbol(key);
				const host: BackgroundFrame = {
					id,
					binding,
					read: async (operation) => {
						const epoch = this.epoch;
						const active = () =>
							this.options.current() &&
							!this.paused &&
							this.frames.get(key)?.host.id === id &&
							this.epoch === epoch;
						if (active()) {
							const result = await operation();
							if (active()) return result;
						}
						return { ok: false, code: 'canceled' };
					},
					ready: (send) => {
						const f = this.frames.get(key);
						if (f?.host.id === id) {
							f.send = send;
							this.pump();
						}
					},
					close: () => {
						if (this.frames.get(key)?.host.id === id) {
							this.queues.delete(key);
							this.resets.delete(key);
							this.retire(key);
							this.pump();
						}
					},
					notify: (params) => this.notify(key, id, params)
				};
				frame = { host, last: this.now(), busy: false };
				this.frames.set(key, frame);
				this.publish();
			}
			if (!frame.send || frame.busy) continue;
			if (this.resets.delete(key)) frame.send('reset', {});
			const waiting = this.queues.get(key)?.[0];
			if (waiting) void this.deliver(key, frame, waiting);
		}
	}
	private async deliver(key: string, frame: Frame, event: RecordEvent) {
		frame.busy = true;
		const epoch = this.epoch;
		try {
			const { allowed } = await this.options.check(tuple(event));
			if (epoch !== this.epoch || !this.options.current() || this.frames.get(key) !== frame) return;
			const q = this.queues.get(key);
			if (q?.[0] !== event) return;
			q.shift();
			if (!q.length) this.queues.delete(key);
			if (!allowed || !matches(frame.host.binding, event)) return;
			const { kind, write, read, field, from, to, transition, by_me, at } = event;
			frame.last = this.now();
			frame.send?.('record_event', {
				handle: this.handles.issue(frame.host.id, event),
				kind,
				write,
				read,
				record: { id: event.record_id },
				field,
				from,
				to,
				transition,
				by_me,
				at,
				expires_in_ms: 60000
			});
		} finally {
			frame.busy = false;
			queueMicrotask(() => this.pump());
		}
	}
	private async notify(
		key: string,
		id: symbol,
		params: Record<string, unknown>
	): Promise<HostTransportResult> {
		const event = this.handles.consume(id, params.handle),
			frame = this.frames.get(key),
			binding = this.bindings.get(key);
		if (!event || !frame || frame.host.id !== id) return { ok: false, code: 'invalid_params' };
		if (!binding?.grants.includes('ui.notify')) return { ok: false, code: 'denied' };
		const kind = binding.kinds.find(
			(k) => k.key === event.kind && k.subscription === event.subscription
		);
		const template = kind?.templates.find((t) => t.id === (params.template ?? 'default'));
		if (!template) return { ok: false, code: 'invalid_params' };
		const refused = (reason: string) => ({ ok: true as const, result: { shown: false, reason } });
		if (this.paused || !this.options.current() || !matches(binding, event))
			return refused('disabled');
		const epoch = this.epoch;
		const answer = await this.options.check(tuple(event));
		if (this.frames.get(key) !== frame) return { ok: false, code: 'invalid_params' };
		if (!answer.allowed || this.epoch !== epoch || !this.options.current())
			return refused('denied');
		const now = this.now();
		frame.last = now;
		const rate = this.rates.get(key) ?? { shown: [], moreUntil: 0 };
		rate.shown = rate.shown.filter((t) => t > now - 10000);
		const more = rate.shown.length >= 6;
		if (more && rate.moreUntil > now) return refused('coalesced');
		if (more) rate.moreUntil = now + 10000;
		else rate.shown.push(now);
		this.rates.set(key, rate);
		this.options.display(
			{
				id: event.id,
				tuple: tuple(event),
				label: binding.name,
				template,
				more,
				tone: !more && params.sound !== false && tones.includes(event.sound) ? event.sound : null
			},
			answer
		);
		return more ? refused('coalesced') : { ok: true, result: { shown: true } };
	}
}
