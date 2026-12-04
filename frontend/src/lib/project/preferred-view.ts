/**
 * Per-project default view preference stored in localStorage.
 * Lets users pin their favourite landing tab (e.g. Board or Issues) for a project,
 * while explicit navigation to Overview (`?view=overview`) always stays on Overview.
 */

export type ProjectDefaultView = 'overview' | 'board' | 'issues' | 'cycles' | 'forms';

const STORAGE_PREFIX = 'sv.project.defaultView.';
const VALID_VIEWS = new Set<ProjectDefaultView>(['overview', 'board', 'issues', 'cycles', 'forms']);

export function getPreferredProjectView(projectId: string): ProjectDefaultView | null {
	if (typeof window === 'undefined' || !projectId) return null;
	try {
		const value = window.localStorage.getItem(`${STORAGE_PREFIX}${projectId}`);
		if (value && VALID_VIEWS.has(value as ProjectDefaultView)) {
			return value as ProjectDefaultView;
		}
	} catch {
		// Ignore storage access errors in private contexts.
	}
	return null;
}

export function setPreferredProjectView(projectId: string, view: ProjectDefaultView | null): void {
	if (typeof window === 'undefined' || !projectId) return;
	try {
		const key = `${STORAGE_PREFIX}${projectId}`;
		if (!view || view === 'overview') {
			window.localStorage.removeItem(key);
		} else {
			window.localStorage.setItem(key, view);
		}
	} catch {
		// Ignore storage access errors.
	}
}

/** Auto-generate a clean uppercase project key (2-10 chars) from a project name. */
export function suggestProjectKey(name: string): string {
	const trimmed = name.trim();
	if (!trimmed) return '';
	const words = trimmed
		.replace(/[^a-zA-Z0-9\s]/g, ' ')
		.split(/\s+/)
		.filter(Boolean);
	if (words.length >= 2) {
		const initials = words
			.map((w) => w[0])
			.join('')
			.toUpperCase()
			.slice(0, 6);
		if (initials.length >= 2) return initials;
	}
	const alnum = trimmed.replace(/[^a-zA-Z0-9]/g, '').toUpperCase();
	if (alnum.length >= 2) return alnum.slice(0, 6);
	// Non-ASCII names (e.g. Chinese): deterministic short readable key
	let hash = 0;
	for (let i = 0; i < trimmed.length; i += 1) {
		hash = (hash * 31 + trimmed.charCodeAt(i)) % 9000;
	}
	return `P${String(hash + 1000).slice(0, 4)}`;
}

/** Auto-generate a valid lowercase slug from a workspace name (including non-ASCII fallback). */
export function suggestWorkspaceSlug(name: string): string {
	const trimmed = name.trim();
	if (!trimmed) return '';
	const ascii = trimmed
		.toLowerCase()
		.replace(/[^a-z0-9\s-]/g, '')
		.replace(/\s+/g, '-')
		.replace(/-+/g, '-')
		.replace(/^-|-$/g, '')
		.slice(0, 28);
	if (ascii.length >= 2) return ascii;
	let hash = 0;
	for (let i = 0; i < trimmed.length; i += 1) {
		hash = (hash * 31 + trimmed.charCodeAt(i)) % 90000;
	}
	return `ws-${hash + 10000}`;
}
