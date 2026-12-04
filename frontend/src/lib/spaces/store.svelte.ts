/**
 * Shared reactive Svelte 5 store for workspace Composable Spaces (`sv_spaces` + `sv_mounts`).
 *
 * Workspace-keyed with deduplicated in-flight promises so the Left Secondary Column,
 * `/workspace/{ws}/spaces`, and Workspace Home stay instantly synchronized without reloads.
 */
import type { ApiResult } from '#lib/api/client.js';
import {
	listSpaces,
	type MountResponse,
	type SpaceResponse,
	type SpacesTreeResponse
} from '#lib/api/spaces.js';

export type SpacesLoadStatus = 'idle' | 'loading' | 'ready' | 'error' | 'forbidden';

export interface WorkspaceSpacesState {
	status: SpacesLoadStatus;
	spaces: SpaceResponse[];
	mounts: MountResponse[];
	error: string | null;
}

export interface SpacesStoreLike {
	state(workspaceId: string): WorkspaceSpacesState;
	load(workspaceId: string, force?: boolean): Promise<WorkspaceSpacesState>;
	refresh(workspaceId: string): Promise<WorkspaceSpacesState>;
	invalidate(workspaceId?: string): void;
}

export type SpacesLoader = (workspaceId: string) => Promise<ApiResult<SpacesTreeResponse>>;

export const IDLE_SPACES_STATE: WorkspaceSpacesState = {
	status: 'idle',
	spaces: [],
	mounts: [],
	error: null
};

export class SpacesStore implements SpacesStoreLike {
	#states = $state.raw<Record<string, WorkspaceSpacesState>>({});
	#inFlight: Record<string, Promise<WorkspaceSpacesState> | undefined> = {};
	#generation: Record<string, number> = {};
	#epoch = 0;

	constructor(private readonly loader: SpacesLoader = (ws) => listSpaces(ws)) {}

	state(workspaceId: string): WorkspaceSpacesState {
		if (!workspaceId) return IDLE_SPACES_STATE;
		return this.#states[workspaceId] ?? IDLE_SPACES_STATE;
	}

	/**
	 * Loads a workspace's spaces and mounts. Deduplicates concurrent non-forced requests and keeps
	 * previously loaded data visible during background refreshes.
	 */
	load(workspaceId: string, force = false): Promise<WorkspaceSpacesState> {
		if (!workspaceId) return Promise.resolve(IDLE_SPACES_STATE);

		const current = this.#states[workspaceId] ?? IDLE_SPACES_STATE;
		if (!force) {
			const pending = this.#inFlight[workspaceId];
			if (pending) return pending;
			if (current.status === 'ready') return Promise.resolve(current);
		}

		const epoch = this.#epoch;
		const mine = (this.#generation[workspaceId] ?? 0) + 1;
		this.#generation[workspaceId] = mine;

		if (current.status !== 'ready') {
			this.#states = {
				...this.#states,
				[workspaceId]: {
					status: 'loading',
					spaces: current.spaces,
					mounts: current.mounts,
					error: null
				}
			};
		}

		const promise: Promise<WorkspaceSpacesState> = (async () => {
			let next: WorkspaceSpacesState;
			try {
				const res = await this.loader(workspaceId);
				if (res.code === 0 && res.data) {
					next = {
						status: 'ready',
						spaces: res.data.spaces,
						mounts: res.data.mounts,
						error: null
					};
				} else if (res.code === 403) {
					next = {
						status: 'forbidden',
						spaces: [],
						mounts: [],
						error: res.message || null
					};
				} else {
					const latest = this.#states[workspaceId] ?? current;
					next = {
						status: 'error',
						spaces: latest.spaces,
						mounts: latest.mounts,
						error: res.message || null
					};
				}
			} catch {
				const latest = this.#states[workspaceId] ?? current;
				next = {
					status: 'error',
					spaces: latest.spaces,
					mounts: latest.mounts,
					error: null
				};
			}

			if (this.#epoch === epoch && this.#generation[workspaceId] === mine) {
				this.#states = { ...this.#states, [workspaceId]: next };
			}
			return this.#states[workspaceId] ?? next;
		})();

		this.#inFlight[workspaceId] = promise;
		void promise.finally(() => {
			if (this.#inFlight[workspaceId] === promise) {
				delete this.#inFlight[workspaceId];
			}
		});

		return promise;
	}

	/** Forces a reload of `workspaceId`, keeping current items rendered until the response arrives. */
	refresh(workspaceId: string): Promise<WorkspaceSpacesState> {
		return this.load(workspaceId, true);
	}

	/** Synchronously updates or inserts a mount in the cached workspace state. */
	upsertMount(workspaceId: string, mount: MountResponse): void {
		const current = this.#states[workspaceId];
		if (!current || current.status !== 'ready') return;
		const exists = current.mounts.some((item) => item.id === mount.id);
		const mounts = exists
			? current.mounts.map((item) => (item.id === mount.id ? mount : item))
			: [...current.mounts, mount];
		this.#states = {
			...this.#states,
			[workspaceId]: { ...current, mounts }
		};
	}

	/** Synchronously removes a detached mount from the cached workspace state. */
	removeMount(workspaceId: string, mountId: string): void {
		const current = this.#states[workspaceId];
		if (!current || current.status !== 'ready') return;
		this.#states = {
			...this.#states,
			[workspaceId]: {
				...current,
				mounts: current.mounts.filter((item) => item.id !== mountId)
			}
		};
	}

	/** Marks one workspace (or all workspaces when omitted) stale so the next load fetches fresh data. */
	invalidate(workspaceId?: string): void {
		if (!workspaceId) {
			this.clear();
			return;
		}
		this.#generation[workspaceId] = (this.#generation[workspaceId] ?? 0) + 1;
		delete this.#inFlight[workspaceId];
		if (!(workspaceId in this.#states)) return;
		const { [workspaceId]: _removed, ...rest } = this.#states;
		void _removed;
		this.#states = rest;
	}

	/** Clears all cached workspace states and discards in-flight loads (sign-out / user switch). */
	clear(): void {
		this.#epoch += 1;
		this.#inFlight = {};
		this.#generation = {};
		this.#states = {};
	}
}

export const spacesStore = new SpacesStore();
