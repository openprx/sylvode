import { routeFailure } from '#lib/flow/route-failure.js';
import { flowApi } from '#lib/api/flow.js';
import { loadLoro } from '#lib/flow/loro-loader.js';
import { preloadEditorEngine } from '#lib/flow/editor-adapter.js';
import { requireRouteParam } from '#lib/utils/route-params.js';
import type { LayoutLoad } from './$types';
export const load: LayoutLoad = async ({ params }) => {
	if (typeof window !== 'undefined') {
		void loadLoro().catch(() => undefined);
		preloadEditorEngine();
	}
	const workspaceId = requireRouteParam(params.workspaceId, 'workspaceId');
	const result = await flowApi.getWorkspaceScope(workspaceId);
	return {
		workspaceId,
		scopeId: result.data?.scope.id,
		flowEnabled: result.code === 0 && !!result.data,
		...(result.code !== 0 ? routeFailure(result) : {})
	};
};
