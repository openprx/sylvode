// Per-workspace `flow_enabled` flag shared by the app sidebar (Flow nav entry) and the Flow
// settings page (`contracts/ui-surface-v1.md`: "flag false：导航不显示"). Fail closed: anything
// other than a successful read that says `flow_enabled: true` is `false` -- an error envelope,
// a missing `data`, a rejected promise, or a workspace that was never read.

import { writable, type Readable } from 'svelte/store';
import { apiClient, type ApiResult } from '#lib/api/client.js';
import type { FlowFeatureFlags } from '#lib/api/flow.js';
import { FlowCommandService } from '#lib/flow/command-service.js';

export type FlowFeatureFetcher = (workspaceId: string) => Promise<ApiResult<FlowFeatureFlags>>;

export interface FlowFeatureStoreOptions {
	/** Cache TTL in milliseconds per workspace (default 0: no caching). */
	ttlMs?: number;
}

export interface FlowFeatureStore extends Readable<Record<string, boolean>> {
	/** Reads the flag for `workspaceId` and records it; resolves to the recorded value. */
	refresh(workspaceId: string, options?: { force?: boolean }): Promise<boolean>;
	/** Records a flag value the caller already holds from a successful server response. */
	set(workspaceId: string, enabled: boolean): void;
	/** Synchronous read of the recorded value; `false` when never read. */
	enabled(workspaceId: string): boolean;
}

/** The fail-closed reading of one `GET .../features/flow` result. */
export function flowEnabledFromResult(result: ApiResult<FlowFeatureFlags> | null): boolean {
	if (!result || result.code !== 0 || !result.data) return false;
	return result.data.flow_enabled === true;
}

const FLOW_FEATURE_TTL_MS = 60_000;

export function createFlowFeatureStore(
	fetcher: FlowFeatureFetcher,
	options: FlowFeatureStoreOptions = {}
): FlowFeatureStore {
	const ttlMs = options.ttlMs ?? 0;
	const state = writable<Record<string, boolean>>({});
	let snapshot: Record<string, boolean> = {};
	state.subscribe((value) => {
		snapshot = value;
	});
	// Only the newest refresh per workspace may write, so a slow stale read cannot overwrite a
	// value the settings page has just recorded from its own successful PUT.
	const generation = new Map<string, number>();
	const freshUntil = new Map<string, { epoch: number; expiresAt: number }>();
	const inFlight = new Map<string, { epoch: number; promise: Promise<boolean> }>();

	function record(workspaceId: string, enabled: boolean): void {
		state.update((current) => ({ ...current, [workspaceId]: enabled }));
	}

	return {
		subscribe: state.subscribe,
		async refresh(workspaceId: string, opts?: { force?: boolean }): Promise<boolean> {
			const epoch = apiClient.getAuthSessionEpoch();
			const force = opts?.force === true;
			if (!force && ttlMs > 0) {
				const cached = freshUntil.get(workspaceId);
				if (cached && cached.epoch === epoch && Date.now() < cached.expiresAt) {
					return snapshot[workspaceId] === true;
				}
				const pending = inFlight.get(workspaceId);
				if (pending && pending.epoch === epoch) {
					return pending.promise;
				}
			}
			const mine = (generation.get(workspaceId) ?? 0) + 1;
			generation.set(workspaceId, mine);
			const promise = (async () => {
				let enabled = false;
				let succeeded = false;
				try {
					const result = await fetcher(workspaceId);
					enabled = flowEnabledFromResult(result);
					succeeded = result.code === 0 && Boolean(result.data);
				} catch {
					enabled = false;
				}
				if (generation.get(workspaceId) === mine) {
					record(workspaceId, enabled);
					if (ttlMs > 0 && succeeded && apiClient.isAuthSessionEpoch(epoch)) {
						freshUntil.set(workspaceId, { epoch, expiresAt: Date.now() + ttlMs });
					} else {
						freshUntil.delete(workspaceId);
					}
				}
				return snapshot[workspaceId] === true;
			})().finally(() => {
				if (inFlight.get(workspaceId)?.promise === promise) inFlight.delete(workspaceId);
			});
			if (ttlMs > 0) inFlight.set(workspaceId, { epoch, promise });
			return promise;
		},
		set(workspaceId: string, enabled: boolean): void {
			generation.set(workspaceId, (generation.get(workspaceId) ?? 0) + 1);
			inFlight.delete(workspaceId);
			record(workspaceId, enabled);
			if (ttlMs > 0) {
				freshUntil.set(workspaceId, {
					epoch: apiClient.getAuthSessionEpoch(),
					expiresAt: Date.now() + ttlMs
				});
			} else {
				freshUntil.delete(workspaceId);
			}
		},
		enabled(workspaceId: string): boolean {
			return snapshot[workspaceId] === true;
		}
	};
}

const commands = new FlowCommandService();

export const flowFeatureStore = createFlowFeatureStore(
	(workspaceId) => commands.getFlowFeature(workspaceId),
	{ ttlMs: FLOW_FEATURE_TTL_MS }
);
