import adapter from '@sveltejs/adapter-static';
import tailwindcss from '@tailwindcss/vite';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

export default defineConfig(({ isSsrBuild }) => ({
	plugins: [
		tailwindcss(),
		sveltekit({
			adapter: adapter({
				pages: 'build',
				assets: 'build',
				fallback: 'index.html',
				precompress: false,
				strict: true
			}),
			// Local stand-in for the `svelte-i18n` import used across the app. Kit marks
			// `alias` deprecated in favor of package.json imports; this name is not a `#lib`
			// path, and both the typechecker and Vite still resolve it from here.
			alias: { 'svelte-i18n': 'src/lib/i18n/svelte-i18n.ts' }
		})
	],
	resolve: {
		alias: {
			'svelte-i18n': '/src/lib/i18n/svelte-i18n.ts',
			// Pin `loro-crdt` to its async web entry in both dev and production so the WASM
			// module loads via `WebAssembly.instantiateStreaming(fetch(...))` (via `loro-loader.ts`)
			// instead of the synchronous XHR entry, while keeping a single shared WASM instance
			// across `loro-crdt` and `loro-prosemirror`.
			'loro-crdt': 'loro-crdt/web'
		}
	},
	build: {
		// contracts/ui-surface-v1.md item 2: the browser matrix this app targets supports es2022.
		target: 'es2022',
		...(isSsrBuild
			? {}
			: {
					rolldownOptions: {
						output: {
							codeSplitting: {
								minSize: 16384,
								groups: [
									{
										name: 'i18n-zh',
										test: /(?:\/locale\.zh\.json$|\/src\/lib\/i18n\/(?:zh|ux-[^/]+\.zh)\.json$)/,
										priority: 40
									},
									{
										name: 'i18n-en',
										test: /(?:\/locale\.en\.json$|\/src\/lib\/i18n\/(?:en|ux-[^/]+\.en)\.json$)/,
										priority: 40
									},
									{
										name: 'vendor-icons',
										test: /node_modules\/@lucide\/svelte\//,
										minShareCount: 2,
										priority: 30
									},
									{
										name: 'ui-primitives',
										test: /\/src\/lib\/ui\//,
										minShareCount: 2,
										priority: 20
									},
									{
										name: 'app-nav',
										test: /\/src\/lib\/(?:workbench|workspace)\//,
										minShareCount: 2,
										priority: 15
									},
									{
										name: 'app-core',
										test: /\/src\/lib\/(?:api|stores|utils)\//,
										minShareCount: 2,
										priority: 10
									}
								]
							}
						}
					}
				})
	},
	optimizeDeps: {
		// Never let Vite's dev-server esbuild pre-bundling pass re-process the wasm-bindgen glue
		// or the loro-prosemirror binding (contracts/ui-surface-v1.md item 3).
		exclude: ['loro-crdt', 'loro-prosemirror']
	}
}));
