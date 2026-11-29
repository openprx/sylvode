import { apiClient } from '../../api/client';
import type { Binding, Check, EventTuple, Rule, RuleDraft, SoundPrefs } from './types';
export const workspaceBase = (ws: string) => `/api/v1/workspaces/${encodeURIComponent(ws)}`;
const rulesPath = (p: string, key: string) =>
	`/api/v1/projects/${encodeURIComponent(p)}/plugin-packages/${encodeURIComponent(key)}/event-rules`;
type RuleList = { generation: number; rules: Rule[] };
export const eventsApi = {
	discover: (ws: string, signal: AbortSignal, includeHidden = false) =>
		apiClient.request<{ workspace_id: string; items: Binding[] }>(
			'GET',
			workspaceBase(ws) + '/plugin-background' + (includeHidden ? '?include_hidden=true' : ''),
			undefined,
			true,
			{},
			signal
		),
	check: (ws: string, items: EventTuple[], signal: AbortSignal) =>
		apiClient.request<{ items: Check[] }>(
			'POST',
			workspaceBase(ws) + '/plugin-events/check',
			{ items },
			true,
			{},
			signal
		),
	rules: (p: string, key: string) => apiClient.get<RuleList>(rulesPath(p, key)),
	saveRules: (
		p: string,
		key: string,
		expected_generation: number,
		request_id: string,
		rules: RuleDraft[]
	) => apiClient.put<RuleList>(rulesPath(p, key), { expected_generation, request_id, rules }),
	sound: (change: Partial<SoundPrefs>) =>
		apiClient.patch<SoundPrefs>('/api/v1/me/notification-prefs/plugin-sound', change)
};

// Group concurrent delivery/display checks while keeping each result tied to its tuple.
export function checker(ws: string, signal: AbortSignal) {
	let queue: { item: EventTuple; done: (answer: Check) => void }[] = [];
	let flushing = false;
	async function flush() {
		while (queue.length && !signal.aborted) {
			const batch = queue.splice(0, 16);
			const request = AbortSignal.any([signal, AbortSignal.timeout(4000)]);
			const reply = await eventsApi
				.check(
					ws,
					batch.map((x) => x.item),
					request
				)
				.catch(() => null);
			const items =
				reply?.code === 0 && reply.data?.items?.length === batch.length ? reply.data.items : [];
			batch.forEach(({ done }, i) => {
				const value = items[i];
				done(
					!signal.aborted &&
						value?.allowed === true &&
						typeof value.title === 'string' &&
						value.values &&
						typeof value.values === 'object'
						? value
						: { allowed: false }
				);
			});
		}
		for (const { done } of queue) done({ allowed: false });
		queue = [];
		flushing = false;
	}
	return (item: EventTuple) =>
		new Promise<Check>((done) => {
			if (signal.aborted || queue.length >= 64) {
				done({ allowed: false });
				return;
			}
			queue.push({ item, done });
			if (!flushing) {
				flushing = true;
				queueMicrotask(() => void flush());
			}
		});
}
