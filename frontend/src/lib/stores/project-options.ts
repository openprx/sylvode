import { get, writable } from 'svelte/store';
import { projectsApi, type Project } from '#lib/api/projects.js';
import { peekCachedWorkspaces, workspacesApi, type Workspace } from '#lib/api/workspaces.js';

export interface ProjectOption {
	id: string;
	name: string;
	workspace_id: string;
	workspace_name: string;
	type_key: string;
}

interface ProjectOptionsState {
	items: ProjectOption[];
	loading: boolean;
	loaded: boolean;
	error: string | null;
}

const FULL_LOAD_CONCURRENCY = 2;

const initialState: ProjectOptionsState = {
	items: [],
	loading: false,
	loaded: false,
	error: null
};

function sortProjectOptions(items: ProjectOption[]): ProjectOption[] {
	return [...items].sort((a, b) =>
		`${a.workspace_name}/${a.name}`.localeCompare(`${b.workspace_name}/${b.name}`)
	);
}

function mapProjects(
	workspaceId: string,
	workspaceName: string,
	projects: readonly Project[]
): ProjectOption[] {
	return projects.map((project) => ({
		id: project.id,
		name: project.name,
		workspace_id: workspaceId,
		workspace_name: workspaceName,
		type_key: project.type_key
	}));
}

export function createProjectOptionsStore() {
	const { subscribe, set, update } = writable<ProjectOptionsState>(initialState);
	let inFlight: Promise<ProjectOption[]> | null = null;
	const workspaceInFlight = new Map<string, Promise<ProjectOption[]>>();
	const loadedWorkspaces = new Set<string>();
	const workspaceVersions = new Map<string, number>();
	let preferredWorkspaceId: string | null = null;
	let generation = 0;
	let userId: string | null = null;

	function resolveWorkspaceName(workspaceId: string): string {
		const cached = peekCachedWorkspaces()?.find((workspace) => workspace.id === workspaceId);
		if (cached?.name) return cached.name;
		const existing = get({ subscribe }).items.find((item) => item.workspace_id === workspaceId);
		return existing?.workspace_name ?? '';
	}

	async function ensureWorkspaceLoaded(
		workspaceId: string,
		force = false
	): Promise<ProjectOption[]> {
		if (!workspaceId) return [];
		preferredWorkspaceId = workspaceId;

		const current = get({ subscribe });
		if (!force && loadedWorkspaces.has(workspaceId)) {
			return current.items.filter((item) => item.workspace_id === workspaceId);
		}
		if (!force) {
			const pending = workspaceInFlight.get(workspaceId);
			if (pending) return pending;
		}

		const version = generation;
		const wsVersion = (workspaceVersions.get(workspaceId) ?? 0) + 1;
		workspaceVersions.set(workspaceId, wsVersion);

		update((state) => ({ ...state, loading: true, error: null }));

		const task = (async () => {
			try {
				const projectRes = await projectsApi.list(workspaceId, { page: 1, per_page: 100 });
				if (version !== generation || workspaceVersions.get(workspaceId) !== wsVersion) {
					return [];
				}
				if (projectRes.code !== 0 || !projectRes.data) {
					update((state) => ({ ...state, loading: false }));
					return get({ subscribe }).items.filter((item) => item.workspace_id === workspaceId);
				}

				const workspaceName = resolveWorkspaceName(workspaceId);
				const nextWorkspaceItems = mapProjects(
					workspaceId,
					workspaceName,
					projectRes.data.items ?? []
				);

				loadedWorkspaces.add(workspaceId);
				update((state) => ({
					...state,
					items: sortProjectOptions([
						...state.items.filter((item) => item.workspace_id !== workspaceId),
						...nextWorkspaceItems
					]),
					loading: false,
					error: null
				}));
				return nextWorkspaceItems;
			} catch (error) {
				if (version !== generation || workspaceVersions.get(workspaceId) !== wsVersion) {
					return [];
				}
				const message = error instanceof Error ? error.message : 'Failed to load project options';
				update((state) => ({ ...state, loading: false, error: message }));
				return get({ subscribe }).items.filter((item) => item.workspace_id === workspaceId);
			} finally {
				if (version === generation && workspaceVersions.get(workspaceId) === wsVersion) {
					workspaceInFlight.delete(workspaceId);
				}
			}
		})();

		workspaceInFlight.set(workspaceId, task);
		return task;
	}

	async function fetchProjectOptions(
		version: number,
		force: boolean,
		priorityWorkspaceId: string | null
	): Promise<ProjectOption[]> {
		const wsRes = await workspacesApi.list();
		if (wsRes.code !== 0 || !wsRes.data) {
			return [];
		}

		if (version !== generation) return [];
		const workspaceItems = [...(wsRes.data.items ?? [])];
		const targetPriority = priorityWorkspaceId ?? preferredWorkspaceId;
		if (targetPriority) {
			const priorityIndex = workspaceItems.findIndex(
				(workspace) => workspace.id === targetPriority
			);
			if (priorityIndex > 0) {
				const [priority] = workspaceItems.splice(priorityIndex, 1);
				workspaceItems.unshift(priority);
			}
		}

		const resultsByWorkspace = new Map<string, ProjectOption[]>();
		const queue: Workspace[] = [];
		const existingItems = get({ subscribe }).items;

		for (const workspace of workspaceItems) {
			if (!force && loadedWorkspaces.has(workspace.id)) {
				resultsByWorkspace.set(
					workspace.id,
					existingItems
						.filter((item) => item.workspace_id === workspace.id)
						.map((item) => ({ ...item, workspace_name: workspace.name }))
				);
			} else {
				queue.push(workspace);
			}
		}

		let cursor = 0;
		const workerCount = Math.min(FULL_LOAD_CONCURRENCY, queue.length);
		const runWorker = async (): Promise<void> => {
			while (cursor < queue.length) {
				if (version !== generation) return;
				const workspace = queue[cursor++];
				const projectRes = await projectsApi.list(workspace.id, { page: 1, per_page: 100 });
				if (version !== generation) return;
				if (projectRes.code !== 0 || !projectRes.data) {
					resultsByWorkspace.set(workspace.id, []);
					continue;
				}
				resultsByWorkspace.set(
					workspace.id,
					mapProjects(workspace.id, workspace.name, projectRes.data.items ?? [])
				);
			}
		};

		await Promise.all(Array.from({ length: workerCount }, () => runWorker()));
		if (version !== generation) return [];

		for (const workspace of workspaceItems) {
			loadedWorkspaces.add(workspace.id);
		}
		return sortProjectOptions(Array.from(resultsByWorkspace.values()).flat());
	}

	async function ensureLoaded(
		force = false,
		options?: { priorityWorkspaceId?: string | null }
	): Promise<ProjectOption[]> {
		const current = get({ subscribe });
		if (!force && current.loaded) {
			return current.items;
		}
		if (!force && inFlight) {
			return inFlight;
		}

		if (force) {
			generation++;
			loadedWorkspaces.clear();
			workspaceInFlight.clear();
		}
		const version = generation;
		const priorityWorkspaceId = options?.priorityWorkspaceId ?? null;
		update((state) => ({ ...state, loading: true, error: null }));
		const task = (async () => {
			try {
				const items = await fetchProjectOptions(version, force, priorityWorkspaceId);
				if (version !== generation) return [];
				update(() => ({ items, loading: false, loaded: true, error: null }));
				return items;
			} catch (error) {
				if (version !== generation) return [];
				const message = error instanceof Error ? error.message : 'Failed to load project options';
				update((state) => ({ ...state, loading: false, error: message }));
				return current.items;
			} finally {
				if (version === generation) inFlight = null;
			}
		})();

		inFlight = task;
		return task;
	}

	function clearInternal(): void {
		generation++;
		inFlight = null;
		workspaceInFlight.clear();
		loadedWorkspaces.clear();
		workspaceVersions.clear();
		preferredWorkspaceId = null;
		set(initialState);
	}

	return {
		subscribe,
		ensureWorkspaceLoaded,
		ensureLoaded,
		refresh: () => ensureLoaded(true),
		reset: clearInternal,
		selectUser: (id: string | null) => {
			if (id === userId) return;
			userId = id;
			clearInternal();
		}
	};
}

export const projectOptionsStore = createProjectOptionsStore();
