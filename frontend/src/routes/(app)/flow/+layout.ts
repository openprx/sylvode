import { routeFailure } from '#lib/flow/route-failure.js';
import { isConversionJobId } from '#lib/flow/conversion-job.js';
import { flowApi } from '#lib/api/flow.js';
import { loadLoro } from '#lib/flow/loro-loader.js';
import { preloadEditorEngine } from '#lib/flow/editor-adapter.js';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ params }) => {
	// Overlap WASM + ProseMirror module preloading with route API calls so navigating into
	// Flow does not wait sequentially for object/home requests before starting WASM fetch.
	if (typeof window !== 'undefined') {
		void loadLoro().catch(() => undefined);
		preloadEditorEngine();
	}
	// An object-centric link is authorized independently from personal provisioning. The caller's
	// own home is navigation context only; a shared source never reveals its ancestors or siblings.
	if (params.objectId) {
		const [capabilities, object, home] = await Promise.all([
			flowApi.getCapabilities(),
			flowApi.getObject(params.objectId),
			flowApi.getHome()
		]);
		if (capabilities.code !== 0 || !capabilities.data)
			return {
				flowEnabled: false,
				...routeFailure(capabilities),
				error: capabilities.message
			};
		if (object.code !== 0 || !object.data) return { flowEnabled: false, ...routeFailure(object) };
		if (home.code === 0 && home.data) return { flowEnabled: true, scopeId: home.data.scope.id };
		if (object.data.workspace_id) {
			const legacy = await flowApi.getWorkspaceScope(object.data.workspace_id);
			if (legacy.code === 0 && legacy.data)
				return {
					flowEnabled: true,
					scopeId: legacy.data.scope.id,
					workspaceId: object.data.workspace_id
				};
		}
		return { flowEnabled: true, scopeId: object.data.scope_id, navigationEnabled: false };
	}

	if (params.jobId) {
		// The job view owns its safe empty state. Only an authorized job may select
		// a source object or provide navigation context.
		if (!isConversionJobId(params.jobId)) {
			const capabilities = await flowApi.getCapabilities();
			if (capabilities.code !== 0 || !capabilities.data)
				return {
					flowEnabled: false,
					...routeFailure(capabilities),
					error: capabilities.message
				};
			return { flowEnabled: true, navigationEnabled: false };
		}
		const [capabilities, job, home] = await Promise.all([
			flowApi.getCapabilities(),
			flowApi.getConversion(params.jobId),
			flowApi.getHome()
		]);
		if (capabilities.code !== 0 || !capabilities.data)
			return {
				flowEnabled: false,
				...routeFailure(capabilities),
				error: capabilities.message
			};
		if (job.code === 404 || job.code === 403)
			return { flowEnabled: true, navigationEnabled: false };
		if (job.code !== 0 || !job.data) return { flowEnabled: false, ...routeFailure(job) };
		const objectId = job.data.source_object_id;
		if (objectId) {
			const object = await flowApi.getObject(objectId);
			if (object.code !== 0 || !object.data) return { flowEnabled: false, ...routeFailure(object) };
			if (home.code === 0 && home.data) return { flowEnabled: true, scopeId: home.data.scope.id };
			if (object.data.workspace_id) {
				const legacy = await flowApi.getWorkspaceScope(object.data.workspace_id);
				if (legacy.code === 0 && legacy.data)
					return {
						flowEnabled: true,
						scopeId: legacy.data.scope.id,
						workspaceId: object.data.workspace_id
					};
			}
			return { flowEnabled: true, scopeId: object.data.scope_id, navigationEnabled: false };
		}
		return {
			flowEnabled: home.code === 0 && !!home.data,
			scopeId: home.data?.scope.id,
			...(home.code !== 0 ? routeFailure(home) : {})
		};
	}

	const [capabilities, home] = await Promise.all([flowApi.getCapabilities(), flowApi.getHome()]);
	if (capabilities.code !== 0 || !capabilities.data)
		return {
			flowEnabled: false,
			...routeFailure(capabilities),
			error: capabilities.message
		};
	return {
		flowEnabled: home.code === 0 && !!home.data,
		scopeId: home.data?.scope.id,
		...(home.code !== 0 ? routeFailure(home) : {})
	};
};
