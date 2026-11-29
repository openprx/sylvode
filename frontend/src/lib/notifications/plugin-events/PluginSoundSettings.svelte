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
	function hiddenKey(workspace: string) {
		return 'sv-plugin-hidden:' + apiClient.getAuthPrincipal() + ':' + workspace;
	}
	function hidden(workspace: string): Item[] {
		try {
			return JSON.parse(localStorage.getItem(hiddenKey(workspace)) ?? '[]');
		} catch {
			return [];
		}
	}
	$effect(() => {
		const workspace = ws;
		void revision;
		items = [];
		if (!workspace) return;
		const controller = new AbortController();
		void eventsApi.discover(workspace, controller.signal).then((r) => {
			if (controller.signal.aborted) return;
			if (r.code !== 0 || r.data?.workspace_id !== workspace) {
				error = describeResult(r);
				return;
			}
			const enabled = r.data.items.map((b) => ({
				key: b.key,
				project: b.project_id,
				id: b.contribution.id,
				label: b.name,
				hidden: false
			}));
			items = [
				...enabled,
				...hidden(workspace).filter(
					(h) => !enabled.some((i) => i.project === h.project && i.key === h.key && i.id === h.id)
				)
			];
		});
		return () => controller.abort();
	});
	async function toggle(item: Item) {
		const workspace = ws;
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
			error = describeResult(r);
			return;
		}
		const rest = hidden(workspace).filter(
			(i) => !(i.project === item.project && i.key === item.key && i.id === item.id)
		);
		if (!item.hidden) rest.push({ ...item, hidden: true });
		localStorage.setItem(hiddenKey(workspace), JSON.stringify(rest));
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
	{#if spaces.length}<label
			>{$t('pluginEvents.workspace')}
			<select bind:value={ws}
				>{#each spaces as space (space.id)}<option value={space.id}>{space.name}</option
					>{/each}</select
			></label
		>{/if}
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
	{#if error}<p role="alert" class="text-support">{error}</p>{/if}
</fieldset>
