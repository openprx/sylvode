// Project General Settings landing page (no longer redirects blindly to execution runners).
export function load({ params }: { params: { workspaceId: string; projectId: string } }) {
	return {
		workspaceId: params.workspaceId,
		projectId: params.projectId
	};
}
