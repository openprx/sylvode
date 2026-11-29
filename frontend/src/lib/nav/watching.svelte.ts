import { untrack } from 'svelte';
import { get, derived, fromStore } from 'svelte/store';
import { t } from 'svelte-i18n';
import { apiClient, type ApiResult } from '#lib/api/client.js';
import { authStore } from '#lib/stores/auth.js';
import { toast } from '#lib/stores/toast.js';

export interface WatchTarget {
	kind: 'work_item' | 'record';
	id: string;
}
export type WatchEntry = WatchTarget &
	(
		| { accessible: false }
		| {
				accessible?: true;
				key: string;
				title: string;
				state: string;
				href: string;
				updated: boolean;
		  }
	);
export const sameWatch = (a: WatchTarget, b: WatchTarget) => a.kind === b.kind && a.id === b.id;
// Keep the original wire value: Date.parse alone drops PostgreSQL's sub-millisecond precision.
export function latestWatchActivity(timestamps: string[]): string | undefined {
	let latest: string | undefined;
	let millis = -Infinity;
	let fraction = '';
	for (const timestamp of timestamps) {
		const time = Date.parse(timestamp);
		const digits = timestamp.match(/\.(\d+)/)?.[1] ?? '';
		if (time > millis || (time === millis && digits.padEnd(9, '0') > fraction)) {
			latest = timestamp;
			millis = time;
			fraction = digits.padEnd(9, '0');
		}
	}
	return latest;
}

const path = (ws: string) => `/api/v1/workspaces/${encodeURIComponent(ws)}/watching`;
const targetPath = (ws: string, target: WatchTarget) =>
	`${path(ws)}/${target.kind}/${encodeURIComponent(target.id)}`;

class WatchList {
	entries = $state.raw<WatchEntry[]>([]);
	failed = $state(false);
	ready = $state(false);
	focusRevision = $state(0);
	#generation = 0;

	constructor(
		readonly ws: string,
		private readonly cacheKey: string
	) {
		void this.refresh();
	}

	readonly refreshBound = () => {
		this.focusRevision++;
		void this.refresh();
	};

	async refresh() {
		const mine = ++this.#generation;
		this.ready = false;
		const result = await apiClient.get<WatchEntry[]>(path(this.ws));
		if (mine !== this.#generation) return;
		this.failed = result.code !== 0 || !Array.isArray(result.data);
		this.entries = this.failed ? [] : (result.data ?? []);
		this.ready = !this.failed;
	}

	async mutate(result: Promise<ApiResult<unknown>>) {
		const answer = await result;
		if (answer.code !== 0) {
			toast.error(
				get(t)(answer.error_code === 'watch_limit' ? 'nav.watch.limit' : 'nav.watch.failed')
			);
		}
		await lists.get(this.cacheKey)?.list.refresh();
		return answer.code === 0;
	}

	add(target: WatchTarget) {
		return this.mutate(apiClient.put(path(this.ws), { kind: target.kind, id: target.id }));
	}
	remove(target: WatchTarget) {
		return this.mutate(apiClient.delete(targetPath(this.ws, target)));
	}
	seen(target: WatchTarget, seenUntil: string) {
		return this.mutate(
			apiClient.post(`${targetPath(this.ws, target)}/seen`, { seen_until: seenUntil })
		);
	}
	move(target: WatchTarget, before?: WatchTarget) {
		if (before && sameWatch(target, before)) return;
		const readable = this.entries.filter((e) => e.accessible !== false);
		const ids = readable.filter((e) => !sameWatch(e, target)).map(({ kind, id }) => ({ kind, id }));
		if (ids.length === readable.length) return;
		const index = before ? ids.findIndex((e) => sameWatch(e, before)) : ids.length;
		if (index < 0) return;
		ids.splice(index, 0, { kind: target.kind, id: target.id });
		const orderedIds = ids.map(({ id }) => id);
		// A UUID shared by the two target tables needs its kind to identify the entry.
		const ambiguous = orderedIds.some((id, index) => orderedIds.indexOf(id) !== index);
		return this.mutate(
			apiClient.put(`${path(this.ws)}/order`, { ids: ambiguous ? ids : orderedIds })
		);
	}
}

// Mounted controls for the same user/workspace share one request and one focus listener.
// eslint-disable-next-line svelte/prefer-svelte-reactivity -- reference counts are private bookkeeping
const lists = new Map<string, { list: WatchList; refs: number }>();
const viewer = fromStore(derived(authStore, (state) => state.user?.id));
export function refreshWatchedTarget(ws: string, target: WatchTarget) {
	const list = lists.get(`${viewer.current}:${ws}`)?.list;
	if (list && (!list.ready || list.entries.some((entry) => sameWatch(entry, target)))) {
		void list.refresh();
	}
}

export interface WatchListBinding {
	(): WatchList | undefined;
	/**
	 * Join the shared list for the current scope and signed-in user.
	 * Call from the component's own `$effect`: it re-runs when either changes
	 * and the returned cleanup drops the ref. An effect created in this helper
	 * is orphaned during server rendering.
	 */
	connect(): (() => void) | void;
}

export function useWatchList(scope: () => string): WatchListBinding {
	let list = $state<WatchList>();
	function connect() {
		const ws = scope();
		const user = viewer.current;
		if (!user || !ws) {
			list = undefined;
			return;
		}
		const key = `${user}:${ws}`;
		let entry = lists.get(key);
		if (!entry) {
			entry = { list: untrack(() => new WatchList(ws, key)), refs: 0 };
			lists.set(key, entry);
			window.addEventListener('focus', entry.list.refreshBound);
		}
		const active = entry;
		active.refs++;
		list = active.list;
		return () => {
			if (--active.refs === 0) {
				window.removeEventListener('focus', active.list.refreshBound);
				lists.delete(key);
			}
		};
	}
	return Object.assign(() => list, { connect });
}

export const watchDrag = $state<{ item: (WatchTarget & { ws: string; entry: boolean }) | null }>({
	item: null
});
export function startWatchDrag(
	event: DragEvent,
	ws: string,
	target: WatchTarget,
	title: string,
	entry = false
) {
	const dt = event.dataTransfer;
	if (!dt) return;
	dt.effectAllowed = entry ? 'move' : 'copy';
	dt.setData('application/x-sylvode-watch', 'watch');
	const ghost = document.createElement('span');
	ghost.className =
		'fixed left-[-10000px] rounded-control border border-line bg-raised px-3 py-2 text-label text-fg shadow-overlay';
	ghost.textContent = title;
	document.body.append(ghost);
	dt.setDragImage(ghost, 8, 8);
	requestAnimationFrame(() => ghost.remove());
	watchDrag.item = { ws, kind: target.kind, id: target.id, entry };
}
