/**
 * Server-rendered markup of the secondary column: roles, names, current items and states
 * (`lib/shell/column/*.svelte`). Text is the message key (no locale is loaded).
 *
 * Run standalone: `bun tests/shell-column-markup.test.ts`
 */
import { Suite, assert, assertEqual, finish } from './support/harness';
import { MemoryStore } from './support/memory-store';
import { installSvelteSsr, renderToHtml } from './support/svelte-ssr';
import { installRuneModules } from './shell-rune-loader';
import { resolveRoute } from '../src/lib/shell/route-map';

await installRuneModules();
await installSvelteSsr();
const { ShellState } = await import('../src/lib/shell/shell-state.svelte');
const { ColumnData } = await import('../src/lib/shell/column/column-data.svelte');
const { default: NavList } = await import('../src/lib/shell/column/NavList.svelte');
const { default: HomeColumn } = await import('../src/lib/shell/column/HomeColumn.svelte');
const { default: ProjectsColumn } = await import('../src/lib/shell/column/ProjectsColumn.svelte');
const { default: SecondaryColumn } = await import('../src/lib/shell/column/SecondaryColumn.svelte');
const { default: FlowColumn } = await import('../src/lib/shell/column/FlowColumn.svelte');
const { default: BackToListRow } = await import('../src/lib/shell/column/BackToListRow.svelte');
type Apis = import('../src/lib/shell/column/column-data.svelte').ColumnApis;
type Options = import('../src/lib/shell/column/types').ProjectOptionsSource;
type SpacesStoreLike = import('../src/lib/spaces/store.svelte').SpacesStoreLike;
type WorkspaceSpacesState = import('../src/lib/spaces/store.svelte').WorkspaceSpacesState;
type SpaceResponse = import('../src/lib/api/spaces').SpaceResponse;
type MountResponse = import('../src/lib/api/spaces').MountResponse;

const suite = new Suite('shell-column-markup');
const W = 'w1';
const base = (id: string) => `/workspace/${W}/projects/${id}`;
const ok = <T>(data: T) => ({ code: 0, message: 'ok', data });
const page = <T>(items: T[]) => ok({ items, total: items.length, page: 1, per_page: 100 });
const count = (html: string, pattern: RegExp) => (html.match(pattern) ?? []).length;

function makeApis(over: Partial<Apis> = {}): Apis {
	return {
		workspaces: async () => page([{ id: W, name: 'North' }]),
		forms: async () => page([{ id: 'f1', name: 'Orders' }]),
		...over
	} as Apis;
}

function optionsOf(state: {
	items?: Array<{ id: string; name: string; workspace_id: string; type_key: string }>;
	loading?: boolean;
	loaded?: boolean;
	error?: string | null;
}): Options {
	const value = {
		items: (state.items ?? []).map((p) => ({ ...p, workspace_name: 'North' })),
		loading: state.loading ?? false,
		loaded: state.loaded ?? true,
		error: state.error ?? null
	};
	return {
		subscribe(run) {
			run(value);
			return () => {};
		},
		ensureLoaded: async () => {}
	};
}

function makeShell(scope = W, expanded: string[] = []) {
	const shell = new ShellState({
		userId: 'u1',
		local: new MemoryStore(),
		session: new MemoryStore()
	});
	shell.setScope(scope);
	for (const id of expanded) shell.setProjectExpanded(scope, id, true);
	return shell;
}

const viewer = (
	over: Partial<{ workspaceAdmin: boolean; instanceAdmin: boolean; unread: number }> = {}
) => ({
	workspaceAdmin: false,
	instanceAdmin: false,
	unread: 0,
	flow: { personal: true, workspaces: { [W]: true } },
	...over
});
const urlOf = (path: string) => new URL(path, 'http://x');

const ROOT_SPACE_ID = '00000000-0000-4000-8000-000000000001';
const SPACE_1 = 'p1';
const SPACE_2 = 'p2';
const SPACE_1_CHILD = 'p1-child';

function makeSpace(
	over: Partial<SpaceResponse> & Pick<SpaceResponse, 'id' | 'name' | 'slug'>
): SpaceResponse {
	return {
		workspace_id: W,
		parent_id: ROOT_SPACE_ID,
		path: [ROOT_SPACE_ID, over.id],
		depth: 1,
		node_kind: 'space',
		icon: 'folder',
		inherit_acl: true,
		is_system_root: false,
		region_code: 'global',
		default_locale: null,
		position: 0,
		properties: {},
		created_at: '2026-12-01T00:00:00Z',
		updated_at: '2026-12-01T00:00:00Z',
		archived_at: null,
		...over
	};
}

function makeMount(
	over: Partial<MountResponse> & Pick<MountResponse, 'id' | 'space_id' | 'module_kind'>
): MountResponse {
	return {
		workspace_id: W,
		target_id: null,
		mount_mode: 'owned',
		position: 0,
		enabled: true,
		regions: ['global'],
		locales: [],
		config: {},
		created_at: '2026-12-01T00:00:00Z',
		updated_at: '2026-12-01T00:00:00Z',
		...over
	};
}

const sampleSpaces: SpaceResponse[] = [
	makeSpace({
		id: ROOT_SPACE_ID,
		name: 'Root',
		slug: '_root',
		parent_id: null,
		path: [ROOT_SPACE_ID],
		depth: 0,
		node_kind: 'workspace_root',
		is_system_root: true
	}),
	makeSpace({ id: SPACE_1, name: 'Core', slug: 'core', position: 0 }),
	makeSpace({
		id: SPACE_1_CHILD,
		name: 'Sub-Store',
		slug: 'sub-store',
		parent_id: SPACE_1,
		path: [ROOT_SPACE_ID, SPACE_1, SPACE_1_CHILD],
		depth: 2,
		node_kind: 'store',
		icon: 'store',
		position: 0
	}),
	makeSpace({ id: SPACE_2, name: 'Orders', slug: 'orders', position: 1 })
];

const sampleMounts: MountResponse[] = [
	makeMount({ id: 'm-root-flow', space_id: ROOT_SPACE_ID, module_kind: 'flow', position: 0 }),
	makeMount({ id: 'm-p1-issues', space_id: SPACE_1, module_kind: 'work_items', position: 0 }),
	makeMount({
		id: 'm-p1-board-disabled',
		space_id: SPACE_1,
		module_kind: 'board',
		position: 1,
		enabled: false
	}),
	makeMount({ id: 'm-p1-apps', space_id: SPACE_1, module_kind: 'installation', position: 2 }),
	makeMount({ id: 'm-p1-site', space_id: SPACE_1, module_kind: 'site', position: 3 }),
	makeMount({ id: 'm-p2-forms', space_id: SPACE_2, module_kind: 'forms', position: 0 })
];

function spacesStoreOf(over: Partial<WorkspaceSpacesState> = {}): SpacesStoreLike {
	const value: WorkspaceSpacesState = {
		status: over.status ?? 'ready',
		spaces: over.spaces ?? sampleSpaces,
		mounts: over.mounts ?? sampleMounts,
		error: over.error ?? null
	};
	return {
		state: () => value,
		load: async () => value,
		refresh: async () => value,
		invalidate: () => {}
	};
}

const projects = [
	{ id: 'p1', name: 'Core', workspace_id: W, type_key: 'software' },
	{ id: 'p2', name: 'Orders', workspace_id: W, type_key: 'custom_form' },
	{ id: 'p3', name: 'Elsewhere', workspace_id: 'w2', type_key: 'software' }
];

async function projectsHtml(
	path: string,
	opts: {
		expanded?: string[];
		spaces?: SpacesStoreLike;
		scope?: string;
		data?: InstanceType<typeof ColumnData>;
	} = {}
) {
	const url = urlOf(path);
	return renderToHtml(ProjectsColumn, {
		shell: makeShell(opts.scope ?? W, opts.expanded ?? []),
		scope: opts.scope ?? W,
		url,
		ctx: resolveRoute(url, null),
		data: opts.data ?? new ColumnData(makeApis()),
		spacesStore: opts.spaces ?? spacesStoreOf()
	});
}

await suite.checkAsync(
	'nav list: links keep the link role, one current item, expandable rows say so',
	async () => {
		const html = await renderToHtml(NavList, {
			selectedId: 'b',
			rows: [
				{
					id: 'a',
					label: 'Alpha',
					href: '/a',
					glyph: 'folder',
					level: 0,
					parentId: null,
					expandable: true,
					expanded: false
				},
				{
					id: 'b',
					label: 'Beta',
					href: '/b',
					glyph: 'folder',
					level: 1,
					parentId: 'a',
					count: 120
				},
				{
					id: 'c',
					label: 'Gamma',
					href: '/c',
					glyph: 'folder',
					level: 0,
					parentId: null,
					attrs: { 'data-tree-kind': 'forms' }
				}
			]
		});
		assertEqual(count(html, /<a [^>]*data-nav-row/g), 3, 'three links');
		assertEqual(count(html, /aria-current="page"/g), 1, 'one current item');
		assert(
			/<a [^>]*href="\/b"[^>]*aria-current="page"|<a [^>]*aria-current="page"[^>]*href="\/b"/.test(
				html
			),
			'Beta is the current link'
		);
		assertEqual(
			count(html, /aria-expanded="false"/g),
			1,
			'only the expandable row has aria-expanded'
		);
		assert(html.includes('data-tree-kind="forms"'), 'data attributes are rendered');
		assert(html.includes('99+'), 'count is capped');
		assert(
			/class="chevron[^"]*"[^>]*aria-hidden="true"/.test(html) ||
				/aria-hidden="true"[^>]*class="chevron/.test(html),
			'chevron is hidden from assistive technology'
		);
		assertEqual(count(html, /<ul /g), 1, 'one list');
	}
);

await suite.checkAsync(
	'spaces column: top assembler link, direct workbench mounts, and top-level spaces collapsed by default',
	async () => {
		const html = await projectsHtml(`${base('p1')}/issues`);
		assert(
			html.includes('data-testid="nav-spaces-assembler"') &&
				html.includes('href="/workspace/w1/spaces"'),
			'top All spaces · Assembler row'
		);
		assert(
			html.includes('data-nav-section="direct-workbench"') &&
				html.includes('data-mount-kind="flow"'),
			'direct workbench root mount rendered at top level'
		);
		assertEqual(
			count(html, /data-tree-kind="project"/g),
			2,
			'two top-level spaces while collapsed'
		);
		assertEqual(
			count(html, /aria-label="shell\.column\.projects\.current"/g),
			0,
			'no active Space nav while collapsed'
		);
	}
);

await suite.checkAsync(
	'spaces column: expanded space renders ONLY enabled mounts, nested child space, and manage link',
	async () => {
		const html = await projectsHtml(`${base('p1')}/issues`, {
			expanded: ['p1', 'p2']
		});
		assertEqual(
			count(html, /<nav aria-label="shell\.column\.projects\.current"/g),
			1,
			'exactly one current Space nav'
		);
		const nav = html.slice(
			html.indexOf('<nav aria-label="shell.column.projects.current"'),
			html.indexOf('</nav>', html.indexOf('<nav aria-label="shell.column.projects.current"'))
		);
		assert(nav.includes('data-mount-kind="work_items"'), 'enabled work_items mount shown');
		assert(nav.includes('data-mount-kind="installation"'), 'enabled installation mount shown');
		assert(nav.includes('data-mount-kind="site"'), 'enabled site mount shown');
		assert(!nav.includes('data-mount-kind="board"'), 'disabled board mount hidden');
		assert(!nav.includes('data-mount-kind="sprints"'), 'unmounted sprints hidden');
		assert(nav.includes('data-space-id="p1-child"'), 'nested child space rendered');
		assert(
			nav.includes('data-testid="space-manage-link-p1"') &&
				nav.includes('href="/workspace/w1/spaces?space=p1"'),
			'1-click trailing manage link'
		);
		assert(
			/data-tree-kind="issues"[^>]*aria-current="page"|aria-current="page"[^>]*data-tree-kind="issues"/.test(
				html
			),
			'Work Items mount is current'
		);
		assertEqual(count(html, /aria-current="page"/g), 1, 'one current item in the column');
	}
);

await suite.checkAsync(
	'spaces column: a form of an open space with forms mount is listed and expandable',
	async () => {
		const data = new ColumnData(makeApis());
		await data.loadForms('p2');
		const url = `${base('p2')}/forms?form=f1`;
		const html = await projectsHtml(url, { expanded: ['p2'], data });
		assert(html.includes('data-tree-kind="forms"'), 'Forms mount row');
		assertEqual(count(html, /aria-current="page"/g), 1, 'one current item');
	}
);

await suite.checkAsync('spaces column: loading, failed, forbidden and empty states', async () => {
	const loading = await projectsHtml(`/workspace/${W}/spaces`, {
		spaces: spacesStoreOf({ status: 'loading', spaces: [], mounts: [] })
	});
	assert(
		loading.includes('data-column-skeleton') && loading.includes('data-kind="loading"'),
		'skeleton with a status'
	);
	const failed = await projectsHtml(`/workspace/${W}/spaces`, {
		spaces: spacesStoreOf({ status: 'error', spaces: [], mounts: [], error: 'x' })
	});
	assert(failed.includes('data-kind="loadFailed"'), 'load failed block');
	assert(failed.includes('<button'), 'retry button');
	const empty = await projectsHtml(`/workspace/${W}/spaces`, {
		spaces: spacesStoreOf({ status: 'ready', spaces: [], mounts: [] })
	});
	assert(
		empty.includes('data-kind="empty"') && empty.includes('data-testid="spaces-column-empty"'),
		'empty state with CTA to spaces'
	);
});

await suite.checkAsync(
	'home column: contains workspace overview with zero duplicate spaces entry',
	async () => {
		const html = await renderToHtml(HomeColumn, {
			shell: makeShell(W),
			url: urlOf(`/workspace/${W}`),
			unread: 0
		});
		assert(html.includes('data-home-row="workspace-overview"'), 'workspace overview kept');
		assert(!html.includes('data-home-row="workspace-spaces"'), 'duplicate spaces row removed');
	}
);

await suite.checkAsync(
	'projects column: personal scope lists workspaces, with states',
	async () => {
		const data = new ColumnData(makeApis());
		await data.loadWorkspaces();
		const html = await projectsHtml('/workspace', { scope: 'personal', data });
		assertEqual(count(html, /data-workspace-id="w1"/g), 1, 'one workspace row');
		assert(html.includes('href="/workspace/w1/spaces"'), 'row goes to the workspace spaces');
		assert(html.includes('shell.column.projects.personalCaption'), 'caption');
		const idle = await projectsHtml('/workspace', { scope: 'personal' });
		assert(idle.includes('data-column-skeleton'), 'skeleton before the first load');
		const bad = new ColumnData(
			makeApis({ workspaces: async () => ({ code: 500, message: 'x', data: null }) })
		);
		await bad.loadWorkspaces();
		assert(
			(await projectsHtml('/workspace', { scope: 'personal', data: bad })).includes(
				'data-kind="loadFailed"'
			),
			'failed'
		);
		const denied = new ColumnData(
			makeApis({ workspaces: async () => ({ code: 403, message: 'x', data: null }) })
		);
		await denied.loadWorkspaces();
		assert(
			(await projectsHtml('/workspace', { scope: 'personal', data: denied })).includes(
				'data-kind="forbidden"'
			),
			'no permission'
		);
	}
);

await suite.checkAsync('flow column: rows, notice and admin link', async () => {
	const render = (
		scope: string,
		flow: { personal: boolean; workspaces: Record<string, boolean | undefined> },
		admin = false
	) =>
		renderToHtml(FlowColumn, {
			scope,
			url: urlOf('/flow'),
			viewer: { ...viewer({ workspaceAdmin: admin }), flow },
			data: new ColumnData(makeApis()),
			optionsStore: optionsOf({ items: projects })
		});
	const on = await render(W, { personal: true, workspaces: { [W]: true } });
	assert(on.includes('data-testid="global-flow-link"'), 'Private row keeps its test id');
	assert(on.includes('data-flow-section="workspace"'), 'workspace row');
	assert(
		/data-flow-section="private"[^>]*aria-current|aria-current[^>]*data-flow-section="private"/.test(
			on
		),
		'Private is current at /flow'
	);
	const off = await render(W, { personal: false, workspaces: { [W]: false } }, true);
	assert(
		off.includes('shell.column.flow.off') && off.includes('href="/workspace/w1/settings/flow"'),
		'off notice with admin link'
	);
	const member = await render(W, { personal: false, workspaces: { [W]: false } }, false);
	assert(
		member.includes('shell.column.flow.off') && !member.includes('/settings/flow'),
		'member gets no link'
	);
	assert(
		(await render(W, { personal: false, workspaces: {} })).includes('data-kind="loading"'),
		'unknown flag shows loading'
	);
	assert(
		(await render('personal', { personal: false, workspaces: {} })).includes(
			'data-column-note="unavailable-personal"'
		),
		'personal unavailable'
	);
});

async function columnHtml(destination: string, path: string, over: Record<string, unknown> = {}) {
	const url = urlOf(path);
	const shell = (over.shell as ReturnType<typeof makeShell>) ?? makeShell();
	return renderToHtml(SecondaryColumn, {
		destination,
		ctx: resolveRoute(url, null),
		url,
		shell,
		viewer: viewer({ instanceAdmin: true, unread: 4 }),
		windowWidth: 1440,
		data: new ColumnData(makeApis()),
		...over
	});
}

await suite.checkAsync(
	'column frame: element, size, header controls and the destination nav',
	async () => {
		const wide = await columnHtml('home', '/inbox');
		assert(
			wide.includes('data-shell="column"') &&
				wide.includes('data-destination="home"') &&
				wide.includes('data-collapsed="false"'),
			'attributes'
		);
		assert(wide.includes('width: 264px'), '264 wide at 1440');
		assert(wide.includes('width: 232px') === false, 'not 232');
		assert(
			/<nav[^>]*aria-label="shell\.destinations\.home"/.test(wide),
			'nav named by the destination'
		);
		assert(
			wide.includes('data-shell="scope-switcher"') && wide.includes('data-scope="w1"'),
			'scope switcher with the scope'
		);
		assert(wide.includes('data-shell="collapse-column"'), 'collapse button');
		assert(wide.includes('data-shell="search"'), 'search field');
		assert(
			/href="\/inbox"[^>]*aria-current="page"|aria-current="page"[^>]*href="\/inbox"/.test(wide),
			'Notifications is current'
		);
		assert(wide.includes('>4<'), 'unread count');
		const mid = await columnHtml('home', '/inbox', { windowWidth: 1100 });
		assert(mid.includes('width: 232px'), '232 wide at 1100');
		const narrow = await columnHtml('home', '/inbox', { windowWidth: 700 });
		assert(narrow.includes('width: 100%'), 'full width at 700');
		assert(
			!narrow.includes('data-shell="collapse-column"'),
			'no collapse button in the narrow layout'
		);
	}
);

await suite.checkAsync(
	'column frame: collapsed column exposes compact expand control',
	async () => {
		const shell = makeShell();
		shell.setCollapsed('home', true);
		const html = await columnHtml('home', '/inbox', { shell });
		assert(html.includes('data-collapsed="true"'), 'collapsed flag');
		assert(html.includes('data-shell="expand-column"'), 'expand button rendered at rail edge');
		assert(!html.includes('<nav'), 'navigation list hidden while collapsed');
		const narrow = await columnHtml('home', '/inbox', { shell, windowWidth: 700 });
		assert(
			narrow.includes('data-collapsed="false"'),
			'collapse does not apply in the narrow layout'
		);
	}
);

await suite.checkAsync(
	'column frame: Flow starts collapsed on a canvas route until chosen',
	async () => {
		const shell = makeShell();
		const canvas = await columnHtml('flow', '/flow', { shell, routeId: '/(app)/flow' });
		assert(canvas.includes('data-collapsed="true"'), 'collapsed on the canvas route');
		const other = await columnHtml('flow', '/flow/package', {
			shell,
			routeId: '/(app)/flow/package'
		});
		assert(other.includes('data-collapsed="false"'), 'expanded elsewhere');
	}
);

await suite.checkAsync('column frame: governance destination lists its links', async () => {
	const html = await columnHtml('governance', '/proposals');
	assert(html.includes('data-governance-row="proposals"'), 'proposals row');
	assert(html.includes('data-governance-row="config"'), 'admin row');
	assert(
		/data-governance-row="proposals"[^>]*aria-current|aria-current[^>]*data-governance-row="proposals"/.test(
			html
		),
		'proposals current'
	);
});

await suite.checkAsync('back to list row: a named button', async () => {
	const html = await renderToHtml(BackToListRow, { label: 'Projects', onclick: () => {} });
	assert(html.includes('data-shell="back-to-list"') && html.includes('<button'), 'button');
	assert(html.includes('>Projects<'), 'shows the column title');
});

finish(suite.result());
