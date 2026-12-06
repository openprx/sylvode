import { get } from 'svelte/store';
import { editorObservation } from '../flow/editor-batch';
import type { FlowObjectRepository } from '#lib/flow/object-repository.js';
import type { FlowObjectView } from '#lib/api/flow.js';
import type { TaskWorkbench } from './tabs';
export const FLOW_TASK_SESSIONS = 'sv-flow-task-sessions';
interface Pin {
	objectId: string;
	release(): void;
}
/** One repository per verified account (lazily created on first Flow route), at most two resource slots per open task tab. */
export class FlowTaskSessions {
	private repo: FlowObjectRepository | null;
	private repoPromise: Promise<FlowObjectRepository> | null = null;
	private pins = new Map<string, Map<string, Pin>>();
	private disposed = false;
	constructor(
		readonly userId: string,
		private workbench: TaskWorkbench,
		repository?: FlowObjectRepository
	) {
		this.repo = repository ?? null;
	}
	get repository(): FlowObjectRepository | null {
		return this.repo;
	}
	/** Returns the account's shared repository, creating it via `factory` on first Flow mount. */
	ensureRepository(factory: () => FlowObjectRepository): FlowObjectRepository {
		if (!this.repo) this.repo = factory();
		return this.repo;
	}
	private async getRepository(): Promise<FlowObjectRepository> {
		if (this.repo) return this.repo;
		if (!this.repoPromise) {
			this.repoPromise = import('#lib/flow/object-repository.js').then(
				({ FlowObjectRepository }) => {
					if (!this.repo) this.repo = new FlowObjectRepository();
					return this.repo;
				}
			);
		}
		return this.repoPromise;
	}
	async retain(
		tabKey: string,
		slot: 'page' | 'navigator',
		scopeId: string,
		objectId: string,
		object?: FlowObjectView
	): Promise<void> {
		if (
			this.disposed ||
			this.workbench.current.userId !== this.userId ||
			!this.workbench.current.tabs.some((tab) => tab.key === tabKey)
		)
			return;
		let slots = this.pins.get(tabKey);
		if (slots?.get(slot)?.objectId === objectId) return;
		const repository = await this.getRepository();
		if (
			this.disposed ||
			this.workbench.current.userId !== this.userId ||
			!this.workbench.current.tabs.some((tab) => tab.key === tabKey)
		)
			return;
		const opened = await repository.open({
			scopeId,
			objectId,
			object,
			signal: new AbortController().signal
		});
		if (
			this.disposed ||
			this.workbench.current.userId !== this.userId ||
			!this.workbench.current.tabs.some((tab) => tab.key === tabKey)
		) {
			await repository.close(objectId);
			return;
		}
		if (!slots) {
			slots = new Map();
			this.pins.set(tabKey, slots);
			this.workbench.retain(tabKey, () => this.release(tabKey));
		}
		slots.get(slot)?.release();
		let initialized = false;
		let sequence = -1;
		const unsubscribeProjection = repository.getProjection(objectId).subscribe((projection) => {
			if (slot === 'page' && projection.title) this.workbench.setTitle(tabKey, projection.title);
			if (
				initialized &&
				projection.documentSeq > sequence &&
				this.workbench.current.active !== tabKey
			)
				this.workbench.markChanged(tabKey);
			sequence = projection.documentSeq;
			initialized = true;
		});
		const unsubscribePending =
			slot === 'page'
				? opened.pending.subscribe((count) =>
						this.workbench.markDirty(
							tabKey,
							count > 0 || (opened.bodyPending ? get(opened.bodyPending) : 0) > 0
						)
					)
				: () => {};
		const unsubscribeBody =
			slot === 'page'
				? (opened.bodyPending?.subscribe((count) =>
						this.workbench.markDirty(tabKey, count > 0 || get(opened.pending) > 0)
					) ?? (() => {}))
				: () => {};
		let unsubscribeDoc = () => {};
		const unsubscribeGeneration =
			slot === 'page'
				? opened.docGeneration.subscribe(() => {
						unsubscribeDoc();
						unsubscribeDoc = opened.doc.subscribe((event) => {
							editorObservation(opened.doc, this.workbench, () => {
								if (event.by === 'local') this.workbench.markDirty(tabKey, true);
							});
						});
					})
				: () => {};

		slots.set(slot, {
			objectId,
			release: () => {
				unsubscribeProjection();
				unsubscribePending();
				unsubscribeBody();
				unsubscribeGeneration();
				unsubscribeDoc();
				void repository.close(objectId);
			}
		});
	}
	private release(key: string): void {
		const slots = this.pins.get(key);
		if (!slots) return;
		this.pins.delete(key);
		for (const pin of slots.values()) pin.release();
	}
	dispose(): void {
		if (this.disposed) return;
		this.disposed = true;
		for (const key of [...this.pins.keys()]) this.release(key);
		if (this.repo) void this.repo.disposeAll();
		else if (this.repoPromise) void this.repoPromise.then((repo) => repo.disposeAll());
	}
}
