import { randomUuid } from '../../utils/uuid';
import type { Notice } from './runtime';
import type { Check, SoundPrefs, Tone } from './types';
export const channelName = (user: string, ws: string) => `sv-plugin-events:${user}:${ws}`;
// On plain-HTTP installations Web Locks are unavailable. IndexedDB version upgrades
// are exclusive across tabs: a successful upgrader keeps its database connection open
// until it releases leadership. Other upgrades wait in the browser, including on tab crash.
export async function holdLeader(
	locks: LockManager | undefined,
	user: string,
	ws: string,
	signal: AbortSignal,
	run: () => Promise<void>,
	lost: () => void = () => {},
	db: IDBFactory = globalThis.indexedDB
) {
	const name = channelName(user, ws);
	if (locks) {
		try {
			await locks.request(name, { signal, mode: 'exclusive' }, run);
		} catch (error) {
			if (!signal.aborted) throw error;
		}
		return;
	}
	let version: number | undefined;
	while (!signal.aborted) {
		const result = await new Promise<{ connection: IDBDatabase; upgraded: boolean } | null>(
			(resolve, reject) => {
				const request = db.open(name, version);
				let upgraded = false;
				const cancel = () => resolve(null);
				signal.addEventListener('abort', cancel, { once: true });
				request.onupgradeneeded = () => {
					upgraded = true;
				};
				request.onsuccess = () => {
					signal.removeEventListener('abort', cancel);
					if (signal.aborted) {
						request.result.close();
						resolve(null);
					} else resolve({ connection: request.result, upgraded });
				};
				request.onerror = () => {
					signal.removeEventListener('abort', cancel);
					if (request.error?.name === 'VersionError' || signal.aborted) resolve(null);
					else reject(request.error);
				};
			}
		);
		if (!result) {
			version = undefined;
			continue;
		}
		const { connection, upgraded } = result;
		if (upgraded) {
			connection.onclose = lost;
			try {
				if (!signal.aborted) await run();
			} finally {
				connection.onclose = null;
				connection.close();
			}
			return;
		}
		version = connection.version + 1;
		connection.close();
	}
}
export function audible(tone: Tone | null, prefs: SoundPrefs | null) {
	return !!tone && !!prefs && !prefs.muted && prefs.volume > 0;
}
type Presence = { type: 'focus'; tab: string; at: number; visible: boolean; seen: number };
type Message =
	| Presence
	| { type: 'hello' | 'end' | 'invalidate' }
	| { type: 'leave'; tab: string }
	| { type: 'sound_done'; id: string; at: number }
	| { type: 'notice'; notice: Notice; owner: string | null; expires: number };
interface Hooks {
	user: string;
	ws: string;
	signal: AbortSignal;
	current: () => boolean;
	check: (item: Notice['tuple']) => Promise<Check>;
	show: (notice: Notice, answer: Extract<Check, { allowed: true }>, expires: number) => void;
	play: (tone: Tone) => Promise<void>;
	clear: () => void;
	end: () => void;
}
export function coordinate(h: Hooks) {
	const name = channelName(h.user, h.ws),
		channel = new BroadcastChannel(name),
		session = new BroadcastChannel('sv-session');
	const tab = randomUuid(),
		peers = new Map<string, Presence>();
	let focused = document.hasFocus() ? Date.now() : 0,
		leaderSince = 0,
		lastSound = 0;
	let revision = 0;
	function invalidate() {
		revision++;
		reserved = undefined;
		h.clear();
	}
	let reserved: { id: string; until: number } | undefined;
	const current = () => !h.signal.aborted && h.current();
	function presence() {
		if (!current()) return;
		const message: Presence = {
			type: 'focus',
			tab,
			at: focused,
			visible: document.visibilityState === 'visible',
			seen: Date.now()
		};
		peers.set(tab, message);
		channel.postMessage(message);
	}
	function focus() {
		focused = Date.now();
		presence();
	}
	async function present(message: Extract<Message, { type: 'notice' }>, checked?: Check) {
		if (!current() || message.expires <= Date.now()) return;
		if (message.owner) reserved = { id: message.notice.id, until: message.expires + 2000 };
		const started = revision;
		const isOwner = message.owner === tab;
		try {
			const answer = checked ?? (await h.check(message.notice.tuple));
			if (!answer.allowed || started !== revision || !current() || message.expires <= Date.now())
				return;
			h.show(message.notice, answer, message.expires);
			if (current() && isOwner && message.notice.tone) await h.play(message.notice.tone);
		} finally {
			if (isOwner && started === revision && current()) {
				lastSound = Date.now();
				reserved = undefined;
				channel.postMessage({ type: 'sound_done', id: message.notice.id, at: lastSound });
			}
		}
	}
	channel.onmessage = ({ data: m }: { data: Message }) => {
		if (!current()) return;
		switch (m.type) {
			case 'sound_done':
				if (reserved?.id === m.id) reserved = undefined;
				lastSound = Math.max(lastSound, m.at);
				break;
			case 'focus':
				peers.set(m.tab, m);
				break;
			case 'leave':
				peers.delete(m.tab);
				break;
			case 'invalidate':
				invalidate();
				break;
			case 'hello':
				invalidate();
				presence();
				break;
			case 'end':
				h.end();
				break;
			case 'notice':
				void present(m);
				break;
		}
	};
	session.onmessage = ({ data }) => {
		if (data?.type === 'signout' && (!data.user || data.user === h.user)) h.end();
	};
	function close() {
		channel.postMessage({ type: 'leave', tab });
		channel.close();
		session.close();
		clearInterval(heartbeat);
		window.removeEventListener('focus', focus);
		document.removeEventListener('visibilitychange', presence);
	}
	window.addEventListener('focus', focus);
	document.addEventListener('visibilitychange', presence);
	const heartbeat = setInterval(presence, 3000);
	h.signal.addEventListener('abort', close, { once: true });
	presence();
	return {
		invalidate() {
			if (!current()) return;
			invalidate();
			channel.postMessage({ type: 'invalidate' });
		},
		elected() {
			leaderSince = Date.now();
			channel.postMessage({ type: 'hello' });
			presence();
		},
		revoked() {
			if (current()) channel.postMessage({ type: 'end' });
			h.end();
		},
		display(notice: Notice, checked: Extract<Check, { allowed: true }>) {
			if (!current()) return;
			const now = Date.now();
			let owner: string | null = null;
			if (
				notice.tone &&
				(!reserved || reserved.until <= now) &&
				now - leaderSince >= 1000 &&
				now - lastSound >= 2000
			) {
				for (const [key, peer] of peers) if (now - peer.seen > 12000) peers.delete(key);
				owner =
					[...peers.values()].filter((p) => p.visible && p.at > 0).sort((a, b) => b.at - a.at)[0]
						?.tab ?? tab;
				lastSound = now;
			}
			const message = { type: 'notice' as const, notice, owner, expires: now + 8000 };
			channel.postMessage(message);
			void present(message, checked);
		}
	};
}
