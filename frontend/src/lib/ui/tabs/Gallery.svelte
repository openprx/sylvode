<script lang="ts">
	import { t } from 'svelte-i18n';
	import Tabs from './Tabs.svelte';

	let tab = $state('pages');
	const tabs = $derived([
		{ value: 'pages', label: $t('ui.tabs.sample.pages') },
		{ value: 'bindings', label: $t('ui.tabs.sample.bindings') },
		{
			value: 'roles',
			label: $t('ui.tabs.sample.roles'),
			disabled: true,
			disabledReason: $t('ui.gallery.reason')
		},
		{ value: 'settings', label: $t('ui.tabs.sample.settings') }
	]);
</script>

<section data-gallery-section="tabs">
	<h2>tabs</h2>
	<div data-gallery="tabs:panel">
		<Tabs {tabs} bind:value={tab} label={$t('ui.tabs.sample.label')}>
			{#snippet children(current)}
				<p>{$t(`ui.tabs.sample.${current}`)}</p>
			{/snippet}
		</Tabs>
	</div>
</section>
