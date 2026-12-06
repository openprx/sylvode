// Auth-epoch-scoped TTL + in-flight deduplication cache for read-mostly API endpoints.
//
// Every entry is tagged with `apiClient.getAuthSessionEpoch()`, so account switches and sign-out
// isolate cached data immediately with zero cross-account leakage. Only successful (`code === 0`
// with non-null `data`) responses are cached; error envelopes and network failures are never
// cached so transient errors recover on retry.

import { apiClient, type ApiResult } from './client';

interface CacheEntry<T> {
	epoch: number;
	expiresAt: number;
	result: ApiResult<T>;
}

interface InFlightEntry<T> {
	epoch: number;
	promise: Promise<ApiResult<T>>;
}

export interface KeyedApiCache<T> {
	get(
		key: string,
		fetcher: () => Promise<ApiResult<T>>,
		options?: { force?: boolean }
	): Promise<ApiResult<T>>;
	invalidate(key: string): void;
	clear(): void;
}

export interface SingleApiCache<T> {
	get(fetcher: () => Promise<ApiResult<T>>, options?: { force?: boolean }): Promise<ApiResult<T>>;
	clear(): void;
}

export function createKeyedApiCache<T>(ttlMs: number): KeyedApiCache<T> {
	const entries = new Map<string, CacheEntry<T>>();
	const inFlight = new Map<string, InFlightEntry<T>>();

	return {
		get(
			key: string,
			fetcher: () => Promise<ApiResult<T>>,
			options?: { force?: boolean }
		): Promise<ApiResult<T>> {
			const epoch = apiClient.getAuthSessionEpoch();
			const force = options?.force === true;
			const cached = entries.get(key);
			if (!force && cached && cached.epoch === epoch && Date.now() < cached.expiresAt) {
				return Promise.resolve(cached.result);
			}
			const pending = inFlight.get(key);
			if (!force && pending && pending.epoch === epoch) {
				return pending.promise;
			}
			const promise = fetcher()
				.then((result) => {
					if (result.code === 0 && result.data !== null && apiClient.isAuthSessionEpoch(epoch)) {
						entries.set(key, {
							epoch,
							expiresAt: Date.now() + ttlMs,
							result
						});
					}
					return result;
				})
				.finally(() => {
					if (inFlight.get(key)?.promise === promise) {
						inFlight.delete(key);
					}
				});
			inFlight.set(key, { epoch, promise });
			return promise;
		},

		invalidate(key: string): void {
			entries.delete(key);
			inFlight.delete(key);
		},

		clear(): void {
			entries.clear();
			inFlight.clear();
		}
	};
}

export function createSingleApiCache<T>(ttlMs: number): SingleApiCache<T> {
	const keyed = createKeyedApiCache<T>(ttlMs);
	const KEY = 'singleton';
	return {
		get(fetcher, options) {
			return keyed.get(KEY, fetcher, options);
		},
		clear() {
			keyed.clear();
		}
	};
}
