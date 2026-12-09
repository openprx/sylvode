<svelte:options runes />

<script lang="ts">
	import { onMount } from 'svelte';
	import { t } from 'svelte-i18n';
	import { authApi } from '../../api/auth';
	import { apiClient } from '../../api/client';
	import { workspacesApi, type Workspace } from '../../api/workspaces';
	import { pluginExtensionsApi } from '../../api/plugin-packages';
	import { getShell } from '../../shell/context';
	import { describeResult } from '../../i18n/describe';
	import Switch from '../../ui/switch/Switch.svelte';
	import { channelName } from './coordination';
	import { eventsApi } from './api';
	import { defaultSound, type SoundPrefs } from './types';
	type Item = { key: string; id: string; project: string; label: string; hidden: boolean };
	let prefs = $state<SoundPrefs | null>(null),
		busy = $state(false),
		error = $state(''),
		spaces = $state<Workspace[]>([]),
		ws = $state(''),
		items = $state<Item[]>([]),
		revision = $state(0);
	const shell = getShell();
	onMount(() => {
		let active = true;
		void authApi.getPreferences().then((r) => {
			if (active) {
				if (r.code === 0 && r.data) prefs = r.data.notification_prefs.plugin_sound ?? defaultSound;
				else error = describeResult(r);
			}
		});
		void workspacesApi.list().then((r) => {
			if (active && r.code === 0 && r.data) {
				spaces = r.data.items;
				ws = spaces.find((s) => s.id === shell?.scope)?.id ?? spaces[0]?.id ?? '';
			}
		});
		return () => {
			active = false;
		};
	});
	async function sound(change: Partial<SoundPrefs>) {
		busy = true;
		error = '';
		const actor = apiClient.getAuthPrincipal();
		const r = await eventsApi.sound(change);
		busy = false;
		if (r.code !== 0 || !r.data) {
			error = describeResult(r);
			return;
		}
		prefs = r.data;
		const channel = new BroadcastChannel('sv-plugin-sound:' + actor);
		channel.postMessage(r.data);
		channel.close();
	}
	$effect(() => {
		const workspace = ws,
			user = apiClient.getAuthPrincipal();
		if (!workspace || !user) return;
		const refresh = () => revision++;
		const channel = new BroadcastChannel(channelName(user, workspace));
		channel.onmessage = ({ data }) => {
			if (data?.type === 'invalidate' || data?.type === 'end') refresh();
		};
		window.addEventListener('focus', refresh);
		const timer = setInterval(refresh, 60000);
		return () => {
			clearInterval(timer);
			channel.close();
			window.removeEventListener('focus', refresh);
		};
	});
	$effect(() => {
		const workspace = ws;
		void revision;
		items = [];
		if (!workspace) return;
		const controller = new AbortController();
		void eventsApi.discover(workspace, controller.signal, true).then((r) => {
			if (controller.signal.aborted) return;
			if (r.code !== 0 || r.data?.workspace_id !== workspace) {
				error = describeResult(r);
				return;
			}
			items = r.data.items.map((b) => ({
				key: b.key,
				project: b.project_id,
				id: b.contribution.id,
				label: b.name,
				hidden: b.preference.hidden
			}));
		});
		return () => controller.abort();
	});
	async function toggle(item: Item) {
		busy = true;
		error = '';
		const r = item.hidden
			? await pluginExtensionsApi.resetPreference(item.project, item.key, item.id)
			: await pluginExtensionsApi.setPreference(item.project, item.key, item.id, {
					hidden: true,
					collapsed: false,
					position: null
				});
		busy = false;
		if (r.code !== 0) {
			revision++;
			error = describeResult(r);
			return;
		}
		revision++;
	}
</script>

<fieldset class="mt-4 space-y-3 border-t border-line pt-4 text-support text-fg" disabled={busy}>
	<legend class="text-subhead font-semibold">{$t('pluginEvents.settings')}</legend>
	<Switch
		label={$t('pluginEvents.mute')}
		checked={prefs?.muted ?? false}
		disabled={!prefs || busy}
		onchange={(e) => sound({ muted: e.currentTarget.checked })}
	/>
	<label class="flex items-center gap-2"
		>{$t('pluginEvents.volume')}
		<input
			type="range"
			min="0"
			max="100"
			disabled={!prefs}
			value={prefs?.volume ?? 70}
			onchange={(e) => sound({ volume: e.currentTarget.valueAsNumber })}
		/>
		{prefs?.volume ?? 70}%</label
	>
	{#if spaces.length}
		<label class="flex flex-wrap items-center gap-2">
			<span>{$t('pluginEvents.workspace')}</span>
			<select
				bind:value={ws}
				class="rounded-control border border-input bg-field px-3 py-1.5 text-label text-fg"
			>
				{#each spaces as space (space.id)}
					<option value={space.id}>{space.name}</option>
				{/each}
			</select>
		</label>
	{/if}
	{#each items as item (item.project + ':' + item.key + ':' + item.id)}
		<div>
			<Switch
				label={item.label}
				checked={!item.hidden}
				disabled={busy}
				onchange={() => toggle(item)}
			/>
		</div>
	{/each}
	{#if error}<p role="alert" class="text-support text-danger">{error}</p>{/if}
</fieldset>
