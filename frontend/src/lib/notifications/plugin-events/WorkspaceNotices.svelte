<svelte:options runes />

<script lang="ts">
	import { onMount } from 'svelte';
	import { locale, t } from 'svelte-i18n';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import X from '@lucide/svelte/icons/x';
	import { authApi } from '../../api/auth';
	import { apiClient } from '../../api/client';
	import { toast } from '../../stores/toast';
	import { checker, eventsApi } from './api';
	import { holdLeader, coordinate, audible } from './coordination';
	import { stream } from './stream';
	import { BackgroundRuntime, type BackgroundFrame, type Notice } from './runtime';
	import { defaultSound, type Tone, type RecordEvent, type Check, type SoundPrefs } from './types';
	import BackgroundPluginFrame from './BackgroundPluginFrame.svelte';
	let {
		user,
		ws,
		boundary,
		current
	}: {
		user: string;
		ws: string;
		boundary: AbortSignal;
		current: (user: string, ws: string) => boolean;
	} = $props();
	type Row = { notice: Notice; answer: Extract<Check, { allowed: true }>; expires: number };
	let rows = $state.raw<Row[]>([]),
		frames = $state.raw<BackgroundFrame[]>([]);
	let blocked = $state<Tone | null>(null);
	let enableSound = $state(() => {});
	let open: (row: Row) => void = () => {};
	onMount(() => {
		const scope = new AbortController(),
			signal = scope.signal,
			auth = AbortSignal.any([boundary, apiClient.authSessionSignal()]);
		if (auth.aborted) return;
		const actor = user,
			workspace = ws;
		const live = () => !signal.aborted && !auth.aborted && current(actor, workspace);
		const end = () => scope.abort(),
			check = checker(ws, signal);
		let audio: HTMLAudioElement | null = null,
			prefs: SoundPrefs | null = null,
			soundVersion = 0;
		let expiry: ReturnType<typeof setTimeout>;
		function expire() {
			clearTimeout(expiry);
			rows = rows.filter((r) => r.expires > Date.now());
			if (rows.length)
				expiry = setTimeout(
					expire,
					Math.max(1, Math.min(...rows.map((r) => r.expires)) - Date.now())
				);
		}
		let lastPlayback = 0,
			playbackRevision = 0;
		async function play(tone: Tone) {
			if (!live() || !prefs || !audible(tone, prefs) || Date.now() - lastPlayback < 2000) return;
			lastPlayback = Date.now();
			const revision = ++playbackRevision;
			const player = (audio ??= new Audio());
			const ext = player.canPlayType('audio/ogg; codecs="vorbis"') ? 'ogg' : 'mp3';
			player.src = '/sounds/' + tone + '.' + ext;
			player.volume = prefs.volume / 100;
			await player.play().then(
				() => {
					if (live()) blocked = null;
				},
				() => {
					if (live() && revision === playbackRevision) blocked = tone;
				}
			);
		}
		enableSound = () => {
			if (!live() || !audio || !blocked) return;
			// Unlock the same media element under user activation without replaying an expired notice.
			audio.volume = 0;
			void audio.play().then(
				() => {
					if (live()) blocked = null;
				},
				() => {}
			);
		};
		function setSound(value: SoundPrefs) {
			prefs = value;
			if (audio) audio.volume = value.muted ? 0 : value.volume / 100;
			if (value.muted || value.volume === 0) {
				audio?.pause();
				blocked = null;
			}
		}
		let lastSoundLoadAt = 0;
		const SOUND_FOCUS_COOLDOWN_MS = 5 * 60_000;
		async function loadSound() {
			lastSoundLoadAt = Date.now();
			const version = ++soundVersion;
			const r = await authApi.getPreferences();
			if (live() && soundVersion === version && r.code === 0 && r.data)
				setSound(r.data.notification_prefs.plugin_sound ?? defaultSound);
		}
		function onWindowFocus() {
			if (Date.now() - lastSoundLoadAt >= SOUND_FOCUS_COOLDOWN_MS) {
				void loadSound();
			}
		}
		const soundChannel = new BroadcastChannel('sv-plugin-sound:' + user);
		soundChannel.onmessage = ({ data }) => {
			if (!live()) return;
			if (
				typeof data?.muted === 'boolean' &&
				Number.isInteger(data.volume) &&
				data.volume >= 0 &&
				data.volume <= 100
			) {
				soundVersion++;
				setSound(data);
			}
		};
		const PLUGIN_EVENTS_IDLE_DELAY_MS = 800;
		let startTimer: ReturnType<typeof setTimeout> | undefined;
		window.addEventListener('focus', onWindowFocus);
		const tabs = coordinate({
			user,
			ws,
			signal,
			current: live,
			check,
			play,
			end,
			clear: () => {
				playbackRevision++;
				rows = [];
				audio?.pause();
				blocked = null;
				clearTimeout(expiry);
			},
			show: (notice, answer, expires) => {
				rows = [
					...rows.filter((r) => r.notice.id !== notice.id),
					{ notice, answer, expires }
				].slice(-5);
				expire();
			}
		});
		const runtime = new BackgroundRuntime({
			current: live,
			check,
			frames: (f) => (frames = f),
			display: tabs.display
		});
		let suspendedTimer: ReturnType<typeof setTimeout> | undefined;
		let version = 0,
			online = false,
			needsDiscovery = true,
			discovery: AbortController | undefined;
		function pause(reset = false) {
			version++;
			tabs.invalidate();
			discovery?.abort();
			needsDiscovery = true;
			runtime.pause(reset);
			if (!suspendedTimer && runtime.mounted)
				suspendedTimer = setTimeout(() => {
					runtime.suspendFrames();
				}, 1900);
		}
		async function discover(reset = false) {
			pause(reset);
			const v = version;
			if (!online || !live()) return;
			const request = new AbortController();
			discovery = request;
			const r = await eventsApi.discover(ws, request.signal);
			if (!live() || v !== version) return;
			clearTimeout(suspendedTimer);
			suspendedTimer = undefined;
			needsDiscovery = !runtime.applyDiscovery(ws, r, tabs);
		}
		// The 60 s safety net: an unchanged authorization keeps notices, frames and handles; a
		// change or a refusal takes the full pause-and-apply path.
		async function recheck() {
			const v = version;
			if (!online || !live()) return;
			const request = new AbortController();
			discovery = request;
			const r = await eventsApi.discover(ws, request.signal);
			if (!live() || v !== version) return;
			if (runtime.unchanged(ws, r)) return;
			pause();
			clearTimeout(suspendedTimer);
			suspendedTimer = undefined;
			needsDiscovery = !runtime.applyDiscovery(ws, r, tabs);
		}
		let sweep: ReturnType<typeof setInterval>, safety: ReturnType<typeof setInterval>;
		const stopped = new Promise<void>((done) =>
			signal.addEventListener(
				'abort',
				() => {
					clearTimeout(startTimer);
					pause();
					clearTimeout(suspendedTimer);
					runtime.dispose();
					audio?.pause();
					rows = [];
					blocked = null;
					clearTimeout(expiry);
					clearInterval(sweep);
					clearInterval(safety);
					soundChannel.close();
					window.removeEventListener('focus', onWindowFocus);
					auth.removeEventListener('abort', end);
					done();
				},
				{ once: true }
			)
		);
		auth.addEventListener('abort', end, { once: true });
		if (live()) {
			// Defer background plugin SSE and preference fetches so primary route API requests
			// get uncontested HTTP/1.1 browser connection slots on initial load and workspace switch.
			startTimer = setTimeout(() => {
				startTimer = undefined;
				if (!live()) return;
				void loadSound();
				void holdLeader(
					navigator.locks,
					user,
					ws,
					signal,
					async () => {
						if (!live()) return;
						tabs.elected();
						sweep = setInterval(() => runtime.sweep(), 1000);
						safety = setInterval(() => {
							if (!online) return;
							if (needsDiscovery) void discover();
							else if (runtime.mounted) void recheck();
						}, 60000);
						void stream(ws, signal, {
							connected: () => {
								online = true;
								void discover();
							},
							pause: () => {
								online = false;
								pause();
								runtime.dispose();
							},
							revoked: tabs.revoked,
							event(name, data) {
								if (name === 'plugin_event' && data && typeof data === 'object')
									runtime.receive(data as RecordEvent);
								else if (name === 'bindings_changed') {
									const b = data as { project_id: string; key: string; generation: number };
									runtime.invalidate(b.project_id, b.key, b.generation);
									void discover();
								} else if (name === 'reset' || name === 'resync') void discover(name === 'reset');
							}
						});
						await stopped;
					},
					end
				).catch(end);
			}, PLUGIN_EVENTS_IDLE_DELAY_MS);
		}
		open = async (row) => {
			if (!live() || !rows.includes(row)) return;
			const answer = await check(row.notice.tuple);
			if (!live() || !rows.includes(row) || row.expires <= Date.now()) return;
			rows = rows.filter((r) => r !== row);
			if (!answer.allowed) {
				toast.error($t('pluginEvents.unavailable'));
				return;
			}
			const { project_id, record_id } = row.notice.tuple;
			void goto(
				resolve('/(app)/workspace/[workspaceId]/projects/[projectId]/forms/records/[recordId]', {
					workspaceId: ws,
					projectId: project_id,
					recordId: record_id
				})
			);
		};
		return end;
	});
	function copy(row: Row, lang: string | null | undefined) {
		const template = lang?.startsWith('zh')
			? (row.notice.template.zh ?? row.notice.template.en)
			: row.notice.template.en;
		return template.replace(/\{([a-zA-Z0-9_]+)\}/g, (_, key: string) =>
			Object.hasOwn(row.answer.values, key) ? row.answer.values[key] : ''
		);
	}
	function dismiss(id: string) {
		rows = rows.filter((r) => r.notice.id !== id);
	}
</script>

<div hidden inert>
	{#each frames as frame (frame.id)}<BackgroundPluginFrame {frame} />{/each}
</div>
{#if rows.length || blocked}
	<aside
		aria-label={$t('pluginEvents.tray')}
		aria-live="polite"
		class="fixed top-16 right-4 z-50 grid w-80 max-w-[90vw] gap-2"
	>
		{#each rows as row (row.notice.id)}
			<div
				class="flex items-start gap-2 rounded-float border border-overlay-line bg-overlay p-2 text-support text-fg shadow-overlay"
				data-plugin-notice={row.notice.id}
			>
				<button
					type="button"
					class="min-w-0 flex-1 rounded-control p-1 text-left text-support text-fg motion-safe:transition-colors hover:bg-surface focus-visible:outline-2 focus-visible:outline-focus"
					onclick={() => open(row)}
				>
					{#if row.notice.more}{$t('pluginEvents.more', { values: { plugin: row.notice.label } })}
					{:else}<strong>{row.notice.label}</strong> · {copy(
							row,
							$locale
						)}{#if row.answer.title}<span class="block text-meta text-fg-muted"
								>{row.answer.title}</span
							>{/if}{/if}
				</button>
				<button
					type="button"
					class="grid size-7 shrink-0 place-items-center rounded-control text-fg-muted motion-safe:transition-colors hover:bg-surface hover:text-fg focus-visible:outline-2 focus-visible:outline-focus"
					aria-label={$t('pluginEvents.dismiss')}
					data-plugin-notice-dismiss
					onclick={() => dismiss(row.notice.id)}
				>
					<X size={14} aria-hidden="true" />
				</button>
			</div>
		{/each}
		{#if blocked}<button
				type="button"
				class="rounded-control border border-line bg-raised p-2 text-support text-fg underline hover:bg-surface"
				onclick={enableSound}>{$t('pluginEvents.blocked')}</button
			>{/if}
	</aside>
{/if}
