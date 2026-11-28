export type RouteErrorKind = 'notFound' | 'forbidden' | 'failed';

/** Which page the status code is shown as: only 404 and 403 have their own wording. */
export function routeErrorKind(status: number): RouteErrorKind {
	if (status === 404) return 'notFound';
	if (status === 403) return 'forbidden';
	return 'failed';
}

/** Key of the document title for the status. */
export function routeErrorTitleKey(status: number): string {
	return `errorPage.title.${routeErrorKind(status)}`;
}
