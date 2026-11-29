<svelte:options runes />

<script lang="ts">
	import { onMount } from 'svelte';
	import { locale } from 'svelte-i18n';
	import { resolvedTheme } from '../../theme';
	import PluginFrameHost from '../../components/plugins/PluginFrameHost.svelte';
	import { pluginExtensionsApi, type PluginContributionItem } from '../../api/plugin-packages';
	import {
		createExtensionTransport,
		hostContext,
		type HostTransport
	} from '../../plugins/host-methods';
	import { sameGrants } from '../../plugins/contributions';
	import type { BackgroundFrame } from './runtime';
	let { frame }: { frame: BackgroundFrame } = $props();
	let entry = $state.raw<{ item: PluginContributionItem; html: string } | null>(null);
	const transport = $derived(
		entry &&
			createExtensionTransport({
				projectId: frame.binding.project_id,
				item: entry.item,
				enabledRoutes: () => [],
				navigate: () => {},
				onStale: frame.close
			})
	);
	const dispatch: HostTransport = async (method, params, requestId) => {
		if (method === 'host.notify') return frame.notify(params);
		if (!frame.active() || !transport) return { ok: false, code: 'canceled' };
		const result = await transport(method, params, requestId);
		return frame.active() ? result : { ok: false, code: 'canceled' };
	};

	onMount(() => {
		const b = frame.binding;
		const controller = new AbortController();
		void pluginExtensionsApi
			.entry(b.project_id, b.key, b.contribution.id, {}, controller.signal)
			.then((r) => {
				if (controller.signal.aborted) return;
				const item = r.data?.item;
				if (
					r.code !== 0 ||
					!item ||
					!r.data ||
					typeof r.data.html !== 'string' ||
					item.key !== b.key ||
					item.package_id !== b.package_id ||
					item.generation !== b.generation ||
					item.package_sha256 !== b.package_sha256 ||
					item.web_sha256 !== b.web_sha256 ||
					item.version !== b.version ||
					item.contribution.id !== b.contribution.id ||
					item.contribution.kind !== 'background' ||
					item.contribution.slot !== 'workspace.background' ||
					item.contribution.view !== b.contribution.view ||
					item.contribution.form_key != null ||
					item.contribution.route != null ||
					item.preference?.hidden ||
					!sameGrants(item.grants, b.grants)
				) {
					frame.close();
					return;
				}
				entry = r.data;
			});
		const timer = setTimeout(() => {
			if (!entry) frame.close();
		}, 10000);
		return () => {
			clearTimeout(timer);
			controller.abort();
		};
	});
</script>

{#if entry && transport}
	<PluginFrameHost
		html={entry.html}
		webSha256={entry.item.web_sha256}
		grants={entry.item.grants}
		context={hostContext(entry.item, {
			locale: $locale ?? 'en',
			theme: $resolvedTheme,
			projectName: ''
		})}
		transport={dispatch}
		title={frame.binding.name}
		minHeight={0}
		maxHeight={0}
		onClose={frame.close}
		onBackgroundReady={frame.ready}
	/>
{/if}
