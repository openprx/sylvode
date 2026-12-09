// Memoized async loader for `loro-crdt`.
//
// In browser builds (Vite dev and production), `vite.config.ts` aliases `loro-crdt` to
// `loro-crdt/web` so the engine loads via async `WebAssembly.instantiateStreaming(fetch(...))`
// instead of `loro-crdt/browser`'s synchronous XHR + byte-by-byte decode on the main thread.
// Calling the default `__wbg_init()` export once initializes the shared WASM instance for all
// `loro-crdt` consumers (including `vendor/loro-prosemirror`).
//
// Under Node/Bun test runners (no Vite alias), `loro-crdt` resolves via its `node` package export
// (`loro-crdt/nodejs`), which initializes synchronously and exposes no default init function.

type LoroModule = typeof import('loro-crdt');

let loroPromise: Promise<LoroModule> | null = null;

export function loadLoro(): Promise<LoroModule> {
	if (!loroPromise) {
		loroPromise = (async () => {
			const mod = await import('loro-crdt');
			const maybeInit = (mod as unknown as { default?: unknown }).default;
			if (typeof maybeInit === 'function') {
				await (maybeInit as () => Promise<unknown>)();
			}
			return mod;
		})().catch((error) => {
			loroPromise = null;
			throw error;
		});
	}
	return loroPromise;
}
