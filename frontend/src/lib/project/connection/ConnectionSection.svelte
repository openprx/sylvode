<svelte:options runes />

<script lang="ts">
	import { onDestroy, onMount } from 'svelte';
	import { t } from 'svelte-i18n';
	import { beforeNavigate, goto } from '$app/navigation';
	import { botConnectionApi } from '#lib/api/bot-connection.js';
	import { projectsApi } from '#lib/api/projects.js';
	import { toast } from '#lib/stores/toast.js';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import ProjectSettingsShell from '../settings/ProjectSettingsShell.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import {
		NO_BLOCK,
		discard,
		finish,
		needsLeaveConfirmation,
		setStored,
		showBlock,
		type BlockState
	} from './block-state';
	import ConfigBlock from './ConfigBlock.svelte';
	import ConnectForm from './ConnectForm.svelte';
	import ConnectedView from './ConnectedView.svelte';
	import { WAITING_POLL_SECONDS, shouldPollWaiting } from './status';
	import Button from '#lib/ui/button/Button.svelte';
	import { anyWaiting, dropItem, putItem } from './list';
	import type { ConnectionItem, WriteAnswer } from './wire';

	interface Props {
		workspaceId: string;
		projectId: string;
	}
	let { workspaceId, projectId }: Props = $props();

	type Load = 'loading' | 'error' | 'forbidden' | 'ready';
	let load = $state<Load>('loading');
	let projectName = $state('');
	let items = $state<ConnectionItem[]>([]);
	let formOpen = $state(false);
	let conflict = $state(false);
	let refreshing = $state(false);
	let now = $state(new Date());
	/**
	 * The one-time configuration block. It lives here, in this component's state, and nowhere
	 * else: not in a store, storage, the URL or a log. Dropping the component, finishing the
	 * block or agreeing to leave replaces it with `NO_BLOCK`.
	 */
	let block = $state<BlockState>(NO_BLOCK);

	/** Reads the connections again. Never touches `block`: a refresh cannot lose what is on screen. */
	async function reload(): Promise<void> {
		refreshing = true;
		const result = await botConnectionApi.list(projectId);
		refreshing = false;
		now = new Date();
		if (!result.ok) {
			if (load === 'loading') load = 'error';
			else toast.error(result.message);
			return;
		}
		if (result.value.kind === 'reduced') {
			load = 'forbidden';
			return;
		}
		conflict = false;
		items = result.value.items;
		load = 'ready';
	}

	onMount(async () => {
		const project = await projectsApi.get(projectId);
		projectName = project.data?.name ?? '';
		await reload();
	});

	function take(answer: WriteAnswer) {
		items = putItem(items, { connection: answer.connection, status: answer.status });
		conflict = false;
		if (answer.block) block = showBlock(answer.block.text);
	}

	function connected(answer: WriteAnswer) {
		take(answer);
		formOpen = false;
		if (!answer.block)
			toast.success(
				$t('execution.connection.connectedNoChange', {
					values: { directory: answer.connection.execution.working_directory }
				})
			);
	}

	function removed(botId: string) {
		items = dropItem(items, botId);
		conflict = false;
	}

	// --- the status asks again while the runner has not shown up -------------------------------
	let waitedSeconds = 0;
	/** The cards ask again while any of them waits for its runner. */
	const shouldPoll = (waited: number): boolean =>
		items.some((entry) => shouldPollWaiting(entry.status, waited));
	$effect(() => {
		if (!shouldPoll(waitedSeconds)) return;
		const timer = setInterval(() => {
			waitedSeconds += WAITING_POLL_SECONDS;
			if (!shouldPoll(waitedSeconds)) {
				clearInterval(timer);
				return;
			}
			void reload();
		}, WAITING_POLL_SECONDS * 1000);
		return () => clearInterval(timer);
	});
	$effect(() => {
		if (!anyWaiting(items)) waitedSeconds = 0;
	});

	// --- the section asks again when the window gets focus -------------------------------------
	$effect(() => {
		const onFocus = () => void reload();
		window.addEventListener('focus', onFocus);
		return () => window.removeEventListener('focus', onFocus);
	});

	// --- leaving with an unconfirmed block asks -------------------------------------------------
	beforeNavigate((navigation) => {
		if (!needsLeaveConfirmation(block)) return;
		navigation.cancel();
		const target = navigation.to?.url ?? null;
		if (navigation.type === 'leave' || target === null) return;
		void confirmAction({
			title: $t('execution.connection.block.leave'),
			confirmLabel: $t('execution.connection.block.leaveConfirm')
		}).then((leave) => {
			if (!leave) return;
			block = discard();
			// eslint-disable-next-line svelte/no-navigation-without-resolve -- the target is the URL the person was already going to
			void goto(target);
		});
	});
	$effect(() => {
		const warn = (event: BeforeUnloadEvent) => {
			if (!needsLeaveConfirmation(block)) return;
			event.preventDefault();
			event.returnValue = '';
		};
		window.addEventListener('beforeunload', warn);
		return () => window.removeEventListener('beforeunload', warn);
	});
	onDestroy(() => {
		block = discard();
	});
</script>

<ProjectSettingsShell
	title={$t('execution.connection.title')}
	description={$t('execution.connection.description')}
	testId="execution-section"
>
	{#snippet actions()}
		{#if load === 'ready' && block.phase !== 'shown' && !formOpen}
			<Button variant="primary" onclick={() => (formOpen = true)} data-testid="connect-bot">
				{$t('execution.connection.connect')}
			</Button>
		{/if}
	{/snippet}

	{#if load === 'loading'}
		<StateBlock kind="loading" thing={$t('execution.connection.loadingThing')} />
	{:else if load === 'error'}
		<StateBlock
			kind="loadFailed"
			thing={$t('execution.connection.loadingThing')}
			action={{ run: () => void reload() }}
		/>
	{:else if load === 'forbidden'}
		<StateBlock kind="forbidden" message={$t('execution.connection.forbidden')} />
	{:else if block.phase === 'shown'}
		<ConfigBlock
			{block}
			onstored={(stored) => (block = setStored(block, stored))}
			ondone={() => (block = finish(block))}
		/>
	{:else}
		{#if conflict}
			<TipBar
				tone="warning"
				action={{ label: $t('execution.connection.reload'), run: () => void reload() }}
			>
				{$t('execution.connection.conflict')}
			</TipBar>
		{/if}
		{#if formOpen}
			<section class="connect-panel">
				<header class="connect-panel-head">
					<h2 class="connect-panel-title">{$t('execution.connection.connectCardTitle')}</h2>
					<ol class="connect-steps">
						<li>{$t('execution.connection.connectSteps.step1')}</li>
						<li>{$t('execution.connection.connectSteps.step2')}</li>
						<li>{$t('execution.connection.connectSteps.step3')}</li>
					</ol>
				</header>
				<ConnectForm
					{workspaceId}
					{projectId}
					oncancel={() => (formOpen = false)}
					onconnected={connected}
					onreload={() => void reload()}
				/>
			</section>
		{:else if items.length === 0}
			<StateBlock
				kind="empty"
				message={$t('execution.connection.empty')}
				action={{
					label: $t('execution.connection.connect'),
					run: () => (formOpen = true),
					primary: true
				}}
			/>
		{/if}
		{#if items.length > 0}
			<div class="cards">
				{#each items as item (item.connection.bot.id)}
					<ConnectedView
						{workspaceId}
						{projectName}
						connection={item.connection}
						status={item.status}
						{now}
						{refreshing}
						onrefresh={() => void reload()}
						onchanged={take}
						onremoved={removed}
						onconflict={() => (conflict = true)}
					/>
				{/each}
			</div>
		{/if}
	{/if}
</ProjectSettingsShell>

<style>
	.connect-panel {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-5);
		border: var(--rf-border-width) solid var(--rf-line-strong);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.connect-panel-head {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
		padding-bottom: var(--rf-space-4);
		border-bottom: var(--rf-border-width) solid var(--rf-line);
	}
	.connect-panel-title {
		margin: 0;
		font-size: var(--rf-size-subheading);
		line-height: var(--rf-leading-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.connect-steps {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-2) var(--rf-space-5);
		list-style: none;
		margin: 0;
		padding: 0;
		font-size: var(--rf-size-meta);
		color: var(--rf-secondary);
	}
	.cards {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
	}
</style>
