<svelte:options runes />

<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { t } from 'svelte-i18n';
	import Bot from '@lucide/svelte/icons/bot';
	import Check from '@lucide/svelte/icons/check';
	import ChevronDown from '@lucide/svelte/icons/chevron-down';
	import ChevronUp from '@lucide/svelte/icons/chevron-up';
	import Copy from '@lucide/svelte/icons/copy';
	import Folder from '@lucide/svelte/icons/folder';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import ShieldAlert from '@lucide/svelte/icons/shield-alert';
	import Terminal from '@lucide/svelte/icons/terminal';
	import { botConnectionApi, type CallResult, type UpdateInput } from '#lib/api/bot-connection.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import IconButton from '#lib/ui/icon-button/IconButton.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import SettingRow from '#lib/ui/setting-row/SettingRow.svelte';
	import SecurityWarning from '#lib/ui/security-warning/SecurityWarning.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import Tabs from '#lib/ui/tabs/Tabs.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import { tooltip } from '#lib/ui/tooltip/tooltip.js';
	import AdvancedFields from './AdvancedFields.svelte';
	import ConfirmDialogs, { type Pending } from './ConfirmDialogs.svelte';
	import StatusRows from './StatusRows.svelte';
	import { changedFields, draftOf, draftValid, validateDraft, type Draft } from './advanced';
	import { loadDomains, loadLabels, loadStates, type Choice } from './options';
	import { routeServerMessage } from './server-errors';
	import { deliveryChip, runnerChip, runsWithoutPermissionChecks } from './status';
	import {
		attachCommand,
		cliDisplayName,
		tmuxBehaviourCopy,
		tmuxBlock as tmuxBlockOf
	} from './tmux';
	import {
		normalizeDirectory,
		normalizeRunnerUrl,
		validateRunnerUrl,
		validateWorkingDirectory
	} from './validate';
	import { CLIS, type Cli, type Connection, type Status, type WriteAnswer } from './wire';

	type DetailTab = 'connection' | 'governance' | 'credentials';

	interface Props {
		workspaceId: string;
		projectName: string;
		connection: Connection;
		status: Status | null;
		now: Date;
		refreshing: boolean;
		defaultExpanded?: boolean;
		initialTab?: DetailTab;
		onrefresh: () => void;
		/** A write that returned the connection (and, for a rotation, a block). */
		onchanged: (answer: WriteAnswer) => void;
		onremoved: (botId: string) => void;
		/** A stale version: the connection as it now stands. The edited value stays. */
		onconflict: (current: Connection | null) => void;
	}
	let {
		workspaceId,
		projectName,
		connection,
		status,
		now,
		refreshing,
		defaultExpanded = false,
		initialTab = 'connection',
		onrefresh,
		onchanged,
		onremoved,
		onconflict
	}: Props = $props();

	const projectId = $derived(connection.project_id);
	const botId = $derived(connection.bot.id);
	const isTmux = $derived(connection.execution.channel === 'tmux');
	const sessionName = $derived(connection.execution.session_name);
	const botSession = $derived(status?.tmux_session?.scope === 'bot');
	const tmuxBlock = $derived(tmuxBlockOf(connection.execution.cli));
	const warn = $derived(runsWithoutPermissionChecks(status));
	const runner = $derived(status ? runnerChip(status.runner.state) : null);
	const delivery = $derived(status ? deliveryChip(status.last_delivery.state) : null);
	let channelError = $state<string | undefined>(undefined);
	const shared = $derived(
		connection.runner.shared_with_projects.filter((project) => project.id !== projectId)
	);

	let expanded = $state(untrack(() => defaultExpanded));
	let activeTab = $state<DetailTab>(untrack(() => initialTab));
	let copiedAttach = $state(false);

	let states = $state<Choice[]>([]);
	let labels = $state<Choice[]>([]);
	let domains = $state<Choice[]>([]);
	onMount(async () => {
		[states, labels, domains] = await Promise.all([
			loadStates(connection.project_id),
			loadLabels(workspaceId),
			loadDomains(connection.project_id)
		]);
	});

	type Editing = 'url' | 'cli' | 'dir' | null;
	let editing = $state<Editing>(null);
	let editValue = $state('');
	let editError = $state<string | undefined>(undefined);
	let busy = $state(false);
	let pending = $state<Pending>(null);
	let draft = $state<Draft>(untrack(() => draftOf(connection)));
	let advancedSubmitted = $state(false);
	let lastVersion = untrack(() => connection.version);
	$effect(() => {
		// A newer connection (after a save or a reload) replaces the draft with its values.
		if (connection.version !== lastVersion) {
			lastVersion = connection.version;
			draft = draftOf(connection);
			advancedSubmitted = false;
		}
	});

	const advancedErrors = $derived(validateDraft(draft));
	const advancedChange = $derived(changedFields(draft, connection));
	const advancedDirty = $derived(Object.keys(advancedChange).length > 0);
	const detailTabs = $derived([
		{ value: 'connection' as DetailTab, label: $t('execution.connection.card.tabs.connection') },
		{ value: 'governance' as DetailTab, label: $t('execution.connection.card.tabs.governance') },
		{ value: 'credentials' as DetailTab, label: $t('execution.connection.card.tabs.credentials') }
	]);

	function startEdit(field: Exclude<Editing, null>) {
		editing = field;
		editError = undefined;
		editValue =
			field === 'url'
				? connection.runner.url
				: field === 'cli'
					? connection.execution.cli
					: connection.execution.working_directory;
	}

	async function copyAttachCmd(name: string) {
		try {
			await navigator.clipboard.writeText(attachCommand(name));
			copiedAttach = true;
			toast.success($t('execution.connection.card.copiedAttach'));
			setTimeout(() => {
				copiedAttach = false;
			}, 1800);
		} catch {
			toast.error($t('execution.connection.block.copyFailed'));
		}
	}

	/** Runs a write and routes its outcome; returns whether it was applied. */
	async function run(call: () => Promise<CallResult<WriteAnswer>>): Promise<boolean> {
		busy = true;
		channelError = undefined;
		const result = await call();
		busy = false;
		if (result.ok) {
			onchanged(result.value);
			return true;
		}
		if (result.code === 409 && result.current !== null) {
			onconflict(result.current);
			return false;
		}
		const routed = routeServerMessage(result.message);
		if (routed.field === 'channel') {
			channelError = routed.text;
			expanded = true;
			activeTab = 'governance';
		} else if (routed.field === 'other') toast.error(result.message);
		else editError = routed.text;
		return false;
	}

	async function saveField() {
		const message =
			editing === 'url'
				? validateRunnerUrl(editValue)
				: editing === 'dir'
					? validateWorkingDirectory(editValue)
					: null;
		if (message !== null) {
			editError = $t(message);
			return;
		}
		const change: Omit<UpdateInput, 'expected_version'> =
			editing === 'url'
				? { runner_url: normalizeRunnerUrl(editValue) }
				: editing === 'dir'
					? { working_directory: normalizeDirectory(editValue) }
					: { cli: CLIS.find((cli) => cli === editValue) ?? connection.execution.cli };
		if (
			await run(() =>
				botConnectionApi.update(projectId, botId, {
					expected_version: connection.version,
					...change
				})
			)
		)
			editing = null;
	}

	async function saveAdvanced() {
		advancedSubmitted = true;
		if (!draftValid(advancedErrors) || !advancedDirty) return;
		await run(() =>
			botConnectionApi.update(projectId, botId, {
				expected_version: connection.version,
				...advancedChange
			})
		);
	}

	async function enable() {
		if (await run(() => botConnectionApi.enable(projectId, botId, connection.version)))
			toast.success($t('execution.connection.enabledToast'));
	}

	async function confirmed(action: 'disable' | 'rotate' | 'remove') {
		if (action === 'remove') {
			busy = true;
			const result = await botConnectionApi.remove(projectId, botId, connection.version);
			busy = false;
			pending = null;
			if (result.ok) {
				toast.success($t('execution.connection.removed'));
				onremoved(botId);
			} else if (result.code === 409 && result.current !== null) onconflict(result.current);
			else toast.error(result.message);
			return;
		}
		const ok = await run(() =>
			action === 'disable'
				? botConnectionApi.disable(projectId, botId, connection.version)
				: botConnectionApi.rotate(projectId, botId, connection.version)
		);
		pending = null;
		void ok;
	}
</script>

<article class="view" data-testid="connected-view" data-bot-id={botId}>
	<header class="summary-head">
		<div class="identity">
			<span class="bot-badge" aria-hidden="true">
				<Bot size={16} strokeWidth={1.75} />
			</span>
			<div class="title-block">
				<div class="title-line">
					<strong class="bot-name">{connection.bot.name}</strong>
					<StatusChip tone={connection.enabled ? 'success' : 'neutral'}>
						{connection.enabled
							? $t('execution.connection.state.enabled')
							: $t('execution.connection.state.disabled')}
					</StatusChip>
					{#if runner}
						<StatusChip tone={runner.tone}>{$t(runner.key)}</StatusChip>
					{/if}
					{#if warn}
						<span
							class="bypass-pill"
							data-testid="bypass-warning"
							use:tooltip={{ text: $t('execution.connection.warning.bypassBody') }}
						>
							<ShieldAlert size={13} strokeWidth={1.9} aria-hidden="true" />
							<span>{$t('execution.connection.status.badge.bypass')}</span>
						</span>
					{/if}
				</div>
				<div class="subline">
					<span class="channel">
						{$t(`execution.connection.advanced.channel.${connection.execution.channel}`)}
					</span>
					<span class="sep" aria-hidden="true">·</span>
					<span class="cli-name">{cliDisplayName(connection.execution.cli, $t)}</span>
					{#if shared.length > 0}
						<span class="sep" aria-hidden="true">·</span>
						<button
							type="button"
							class="shared"
							use:tooltip={{ text: shared.map((project) => project.name).join(', ') }}
						>
							{$t('execution.connection.state.sharedWith', { values: { count: shared.length } })}
						</button>
					{/if}
				</div>
			</div>
		</div>

		<div class="head-controls">
			<IconButton
				icon={RefreshCw}
				label={$t('execution.connection.status.refresh')}
				disabled={refreshing}
				onclick={onrefresh}
			/>
			<Button
				variant="secondary"
				size="sm"
				aria-expanded={expanded}
				onclick={() => (expanded = !expanded)}
			>
				{#if expanded}
					<ChevronUp size={14} strokeWidth={1.9} aria-hidden="true" />
					{$t('execution.connection.card.collapse')}
				{:else}
					<ChevronDown size={14} strokeWidth={1.9} aria-hidden="true" />
					{$t('execution.connection.card.configure')}
				{/if}
			</Button>
		</div>
	</header>

	<div class="meta-strip">
		<div class="meta-item">
			<span class="meta-label">
				<Folder size={13} strokeWidth={1.75} aria-hidden="true" />
				{$t('execution.connection.card.dirLabel')}
			</span>
			<code class="meta-code" use:tooltip={{ text: connection.execution.working_directory }}>
				{connection.execution.working_directory}
			</code>
		</div>

		{#if isTmux}
			<div class="meta-item">
				<span class="meta-label">
					<Terminal size={13} strokeWidth={1.75} aria-hidden="true" />
					{$t('execution.connection.card.sessionLabel')}
				</span>
				{#if botSession}
					<span class="meta-text" data-testid="tmux-bot-session">
						{$t('execution.connection.tmux.botSession')}
					</span>
				{:else if sessionName}
					<span class="session-pill">
						<code class="meta-code" data-testid="tmux-session-name">{sessionName}</code>
						<button
							type="button"
							class="copy-btn"
							data-testid="tmux-attach"
							aria-label={$t('execution.connection.card.copyAttach')}
							use:tooltip={{ text: attachCommand(sessionName) }}
							onclick={() => copyAttachCmd(sessionName)}
						>
							{#if copiedAttach}
								<Check size={12} strokeWidth={2} aria-hidden="true" />
							{:else}
								<Copy size={12} strokeWidth={1.8} aria-hidden="true" />
							{/if}
							<span>{attachCommand(sessionName)}</span>
						</button>
					</span>
				{/if}
			</div>
		{/if}

		{#if delivery}
			<div class="meta-item meta-delivery">
				<span class="meta-label">{$t('execution.connection.card.deliveryLabel')}</span>
				<StatusChip tone={delivery.tone}>{$t(delivery.key)}</StatusChip>
			</div>
		{/if}
	</div>

	{#if expanded}
		<div class="detail-body">
			<Tabs
				tabs={detailTabs}
				bind:value={activeTab}
				label={$t('execution.connection.card.tabsLabel')}
			>
				{#snippet children(tab)}
					{#if tab === 'connection'}
						<div class="tab-stack">
							{#if warn}
								<SecurityWarning
									tone="warning"
									title={$t('execution.connection.warning.bypassTitle')}
								>
									{$t('execution.connection.warning.bypassBody')}
								</SecurityWarning>
							{/if}

							{#if isTmux}
								<div class="session-note" data-testid="tmux-session">
									<p class="hint">{tmuxBehaviourCopy(connection.execution.cli, $t)}</p>
								</div>
							{/if}

							<section class="settings">
								<SettingRow
									label={$t('execution.connection.runner.address')}
									value={editing === 'url' ? undefined : connection.runner.url}
								>
									{#snippet action()}
										{#if editing !== 'url'}
											<Button variant="secondary" size="sm" onclick={() => startEdit('url')}>
												{$t('execution.connection.change')}
											</Button>
										{/if}
									{/snippet}
								</SettingRow>
								{#if editing === 'url'}
									<div class="edit">
										<TextField
											label={$t('execution.connection.runner.address')}
											bind:value={editValue}
											inputmode="url"
											helper={shared.length > 0
												? $t('execution.connection.runner.affects', {
														values: { count: shared.length + 1 }
													})
												: undefined}
											error={editError}
										/>
										{@render editActions()}
									</div>
								{/if}

								<SettingRow
									label={$t('execution.connection.cli.label')}
									value={editing === 'cli'
										? undefined
										: cliDisplayName(connection.execution.cli, $t)}
								>
									{#snippet action()}
										{#if isTmux}
											<span class="hint" data-testid="cli-fixed">
												{$t('execution.connection.cli.tmuxOnly')}
											</span>
										{:else if editing !== 'cli'}
											<Button variant="secondary" size="sm" onclick={() => startEdit('cli')}>
												{$t('execution.connection.change')}
											</Button>
										{/if}
									{/snippet}
								</SettingRow>
								{#if editing === 'cli'}
									<div class="edit">
										<Select
											label={$t('execution.connection.cli.label')}
											value={editValue}
											options={CLIS.map((value: Cli) => ({
												value,
												label: cliDisplayName(value, $t)
											}))}
											onchange={(value) => (editValue = value ?? editValue)}
										/>
										{@render editActions()}
									</div>
								{/if}

								<SettingRow
									label={isTmux
										? $t('execution.connection.workingDirectoryTmux')
										: $t('execution.connection.workingDirectory')}
									value={editing === 'dir' ? undefined : connection.execution.working_directory}
								>
									{#snippet action()}
										{#if editing !== 'dir'}
											<Button variant="secondary" size="sm" onclick={() => startEdit('dir')}>
												{$t('execution.connection.change')}
											</Button>
										{/if}
									{/snippet}
								</SettingRow>
								{#if editing === 'dir'}
									<div class="edit mono">
										<TextField
											label={$t('execution.connection.workingDirectory')}
											bind:value={editValue}
											error={editError}
										/>
										{@render editActions()}
									</div>
								{/if}
							</section>

							<StatusRows
								{status}
								cli={connection.execution.cli}
								showTmux={connection.execution.channel === 'tmux'}
								{now}
								{refreshing}
								hideRefresh
								{onrefresh}
							/>
							{#if status?.runner.state === 'waiting'}
								<p class="hint">{$t('execution.connection.block.lost')}</p>
							{/if}
						</div>
					{:else if tab === 'governance'}
						<div class="tab-stack governance-pane">
							<AdvancedFields
								bind:draft
								errors={advancedSubmitted ? advancedErrors : validateDraft(draftOf(connection))}
								{states}
								{labels}
								{domains}
								scope={`edit-${botId}`}
								{tmuxBlock}
								{channelError}
							/>
							<div class="actions">
								<Button
									variant="primary"
									loading={busy}
									disabled={!advancedDirty}
									onclick={saveAdvanced}
								>
									{$t('execution.connection.save')}
								</Button>
							</div>
						</div>
					{:else}
						<div class="tab-stack danger-pane">
							<div class="danger-copy">
								<h3 class="danger-title">{$t('execution.connection.card.dangerTitle')}</h3>
								<p class="hint">{$t('execution.connection.card.dangerHint')}</p>
							</div>
							<div class="actions">
								{#if connection.enabled}
									<Button variant="secondary" onclick={() => (pending = 'disable')}>
										{$t('execution.connection.actions.disable')}
									</Button>
								{:else}
									<Button variant="secondary" loading={busy} onclick={enable}>
										{$t('execution.connection.actions.enable')}
									</Button>
								{/if}
								<Button variant="secondary" onclick={() => (pending = 'rotate')}>
									{$t('execution.connection.actions.rotate')}
								</Button>
								<Button variant="danger-quiet" onclick={() => (pending = 'remove')}>
									{$t('execution.connection.actions.remove')}
								</Button>
							</div>
						</div>
					{/if}
				{/snippet}
			</Tabs>
		</div>
	{/if}

	{#snippet editActions()}
		<div class="actions">
			<Button variant="primary" size="sm" loading={busy} onclick={saveField}>
				{$t('execution.connection.save')}
			</Button>
			<Button variant="secondary" size="sm" disabled={busy} onclick={() => (editing = null)}>
				{$t('execution.connection.cancel')}
			</Button>
		</div>
	{/snippet}

	<ConfirmDialogs
		{connection}
		{projectName}
		{pending}
		{busy}
		onconfirm={confirmed}
		onclose={() => (pending = null)}
	/>
</article>

<style>
	.view {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.summary-head {
		display: flex;
		align-items: flex-start;
		justify-content: space-between;
		gap: var(--rf-space-4);
		flex-wrap: wrap;
	}
	.identity {
		display: flex;
		align-items: flex-start;
		gap: var(--rf-space-4);
		min-width: 0;
		flex: 1 1 280px;
	}
	.bot-badge {
		display: inline-flex;
		align-items: center;
		justify-content: center;
		width: 36px;
		height: 36px;
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
		color: var(--rf-primary);
		flex-shrink: 0;
		margin-top: 2px;
	}
	.title-block {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		min-width: 0;
	}
	.title-line {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-3);
	}
	.bot-name {
		font-size: var(--rf-size-subheading);
		line-height: var(--rf-leading-subheading);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.bypass-pill {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		padding: var(--rf-space-2) var(--rf-space-4);
		border-radius: var(--rf-radius-chip);
		background: var(--rf-warning-bg);
		color: var(--rf-warning);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		font-weight: var(--rf-weight-regular);
		cursor: help;
	}
	.subline {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-2);
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
	}
	.sep {
		color: var(--rf-control);
	}
	.shared {
		padding: 0;
		border: 0;
		background: none;
		font: inherit;
		color: var(--rf-secondary);
		cursor: help;
		text-decoration: underline dotted var(--rf-line-strong);
		text-underline-offset: 2px;
	}
	.head-controls {
		display: flex;
		align-items: center;
		gap: var(--rf-space-3);
		flex-shrink: 0;
	}
	.meta-strip {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-4) var(--rf-space-6);
		padding-top: var(--rf-space-4);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.meta-item {
		display: flex;
		align-items: center;
		gap: var(--rf-space-2);
		min-width: 0;
	}
	.meta-delivery {
		margin-left: auto;
	}
	.meta-label {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		color: var(--rf-secondary);
		flex-shrink: 0;
	}
	.meta-code {
		font-family: var(--rf-font-mono-stack);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		color: var(--rf-text);
		background: var(--rf-surface);
		padding: var(--rf-space-1) var(--rf-space-3);
		border-radius: var(--rf-radius-xs);
		max-width: 300px;
		overflow: hidden;
		text-overflow: ellipsis;
		white-space: nowrap;
	}
	.meta-text {
		font-size: var(--rf-size-meta);
		color: var(--rf-secondary);
	}
	.session-pill {
		display: inline-flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.copy-btn {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		padding: var(--rf-space-1) var(--rf-space-3);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-xs);
		background: var(--rf-surface-white);
		color: var(--rf-secondary);
		font-family: var(--rf-font-mono-stack);
		font-size: var(--rf-size-meta);
		line-height: var(--rf-leading-meta);
		cursor: pointer;
		transition:
			border-color var(--rf-duration-fast) var(--rf-ease-standard),
			color var(--rf-duration-fast) var(--rf-ease-standard),
			background-color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.copy-btn:hover {
		border-color: var(--rf-line-strong);
		background: var(--rf-hover);
		color: var(--rf-text);
	}
	.detail-body {
		padding-top: var(--rf-space-4);
		border-top: var(--rf-border-width) solid var(--rf-line);
	}
	.tab-stack {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
	}
	.session-note {
		padding: var(--rf-space-4) var(--rf-space-5);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
	}
	.settings {
		display: flex;
		flex-direction: column;
	}
	.edit {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
		padding: var(--rf-space-4) 0;
		max-width: 560px;
	}
	.mono :global(input) {
		font-family: var(--rf-font-mono-stack);
	}
	.hint {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
		line-height: var(--rf-leading-secondary);
	}
	.governance-pane :global(.advanced) {
		max-width: 560px;
	}
	.danger-pane {
		padding: var(--rf-space-5);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-sm);
		background: var(--rf-surface);
	}
	.danger-copy {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.danger-title {
		margin: 0;
		font-size: var(--rf-size-button);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.actions {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-3);
	}
</style>
