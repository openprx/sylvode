import { apiClient, type ApiResult, type PaginatedData } from '#lib/api/client.js';
import type { Sprint } from '#lib/api/sprints.js';
import { describeResult } from '#lib/i18n/describe.js';
import type { CycleItem, unfinishedTarget } from './page-state';
import { get } from 'svelte/store';
import { t } from 'svelte-i18n';
import { sprintFailureMessage } from '#lib/sprints/rules.js';

export interface Stats {
	committed_at_start: number;
	added_after_start: number;
	removed: number;
	carried_in: number;
	completed: number;
	remaining: number;
	completion_pct: number;
	days_elapsed: number;
	days_left: number;
	health: 'on_track' | 'at_risk' | 'off_track';
	burndown: { day: string; scope: number; remaining: number }[];
}
export interface Retro {
	planned: number;
	completed: number;
	completed_items: { id: string; title: string }[];
	carried_over: { id: string; title: string; target_sprint_id: string }[];
	multi_sprint_items: { id: string; title: string; count: number }[];
}

export function assertSuccess(result: ApiResult<unknown>) {
	if (result.code !== 0)
		throw new Error(sprintFailureMessage(get(t), { ...result, message: describeResult(result) }));
}
export function data<T>(result: ApiResult<T>) {
	assertSuccess(result);
	if (result.data === null) throw new Error(get(t)('cycles.loadIssuesFailed'));
	return result.data;
}
export const statsFor = async (id: string) =>
	data(await apiClient.get<Stats>(`/api/v1/sprints/${id}/stats`));
export const retroFor = async (id: string) =>
	data(await apiClient.get<Retro>(`/api/v1/sprints/${id}/retro`));
export const closeCycle = async (
	id: string,
	status: 'completed' | 'cancelled',
	unfinished: NonNullable<ReturnType<typeof unfinishedTarget>>
) => data(await apiClient.put<Sprint>(`/api/v1/sprints/${id}`, { status, unfinished }));

export async function readItems(
	project: string,
	filter: Record<string, string>,
	signal: AbortSignal,
	keep: (item: CycleItem) => boolean = () => true
) {
	const rows = new Map<string, CycleItem>();
	for (let page = 1; ; page++) {
		const query = new URLSearchParams({
			...filter,
			page: String(page),
			per_page: '100',
			sort_by: 'created_at',
			sort_order: 'asc'
		});
		const batch = data(
			await apiClient.request<PaginatedData<CycleItem>>(
				'GET',
				`/api/v1/projects/${project}/issues?${query}`,
				undefined,
				true,
				{},
				signal
			)
		);
		for (const item of batch.items) if (keep(item)) rows.set(item.id, item);
		if (page >= batch.total_pages) return [...rows.values()];
	}
}

export async function writeMembership(cycle: string, ids: string[], action: 'add' | 'remove') {
	assertSuccess(await apiClient.post(`/api/v1/sprints/${cycle}/items`, { [action]: ids }));
}
