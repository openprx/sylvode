import { resolve } from '$app/paths';

/**
 * Resolves a Flow object route while preserving workspace context whenever `workspaceId` is
 * present, falling back to personal Flow scope only when no workspace ID is available.
 */
export function flowObjectHref(objectId: string, workspaceId?: string | null): string {
	const ws = workspaceId?.trim();
	if (ws) {
		return resolve('/(app)/workspace/[workspaceId]/flow/[objectId]', {
			workspaceId: ws,
			objectId
		});
	}
	return resolve('/(app)/flow/[objectId]', { objectId });
}

/**
 * Resolves a Flow page conversion wizard route while preserving workspace context when available.
 */
export function flowConvertHref(objectId: string, workspaceId?: string | null): string {
	const ws = workspaceId?.trim();
	if (ws) {
		return resolve('/(app)/workspace/[workspaceId]/flow/[objectId]/convert', {
			workspaceId: ws,
			objectId
		});
	}
	return resolve('/(app)/flow/[objectId]/convert', { objectId });
}
