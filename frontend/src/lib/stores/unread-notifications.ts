// Reactive unread notification count shared between the app shell rail badge and notification
// views/mutations so mark-read actions update the badge immediately without waiting for the 30s
// background poll.

import { writable, type Readable } from 'svelte/store';

const countStore = writable<number>(0);

export interface UnreadNotificationsStore extends Readable<number> {
	set(count: number): void;
	adjust(delta: number): void;
	reset(): void;
}

export function setUnreadCount(count: number): void {
	const safe = Number.isFinite(count) ? Math.max(0, Math.floor(count)) : 0;
	countStore.set(safe);
}

export function adjustUnreadCount(delta: number): void {
	if (!Number.isFinite(delta) || delta === 0) return;
	countStore.update((current) => Math.max(0, current + Math.trunc(delta)));
}

export const unreadNotificationsStore: UnreadNotificationsStore = {
	subscribe: countStore.subscribe,
	set: setUnreadCount,
	adjust: adjustUnreadCount,
	reset: () => countStore.set(0)
};
