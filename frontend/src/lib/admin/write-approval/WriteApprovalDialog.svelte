<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { botsApi, type Bot } from '#lib/api/bots.js';
	import { projectsApi, type Project } from '#lib/api/projects.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import Modal from '#lib/components/Modal.svelte';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import Select from '#lib/ui/select/Select.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import Switch from '#lib/ui/switch/Switch.svelte';
	import {
		PROJECT_CHOICES,
		approvalRequest,
		formFromApproval,
		hasApprovalChanges,
		isProjectChoice,
		withProjectChoice,
		type ApprovalForm,
		type ProjectChoice
	} from './rules.js';

	interface Props {
		open: boolean;
		workspaceId: string;
		/** The token whose writes are gated. */
		bot: Bot | null;
		onsaved?: () => void;
	}

	let { open = $bindable(false), workspaceId, bot, onsaved }: Props = $props();

	type Phase = 'loading' | 'ready' | 'failed';
	let phase = $state<Phase>('loading');
	let failure = $state('');
	let loaded = $state<ApprovalForm>({ default: false, projects: {} });
	let form = $state<ApprovalForm>({ default: false, projects: {} });
	let projects = $state<Project[]>([]);
	let saving = $state(false);
	let saveError = $state('');

	const dirty = $derived(phase === 'ready' && hasApprovalChanges(loaded, form));
	const choiceOptions = $derived(
		PROJECT_CHOICES.map((choice) => ({
			value: choice,
			label: $t(`writeApproval.choice.${choice}`)
		}))
	);

	// Reads the token's setting and the workspace's projects each time the dialog opens.
	$effect(() => {
		if (!open || !bot) return;
		void load(bot);
	});

	async function load(target: Bot) {
		phase = 'loading';
		failure = '';
		saveError = '';
		const [saved, listed] = await Promise.all([
			botsApi.getWriteApproval(workspaceId, target.id),
			projectsApi.list(workspaceId)
		]);
		if (!open || bot?.id !== target.id) return;
		if (saved.code !== 0 || !saved.data || listed.code !== 0) {
			failure = describeResult(saved.code !== 0 ? saved : listed);
			phase = 'failed';
			return;
		}
		loaded = formFromApproval(saved.data);
		form = formFromApproval(saved.data);
		projects = [...(listed.data?.items ?? [])].sort(
			(a, b) => a.key.localeCompare(b.key) || a.name.localeCompare(b.name)
		);
		phase = 'ready';
	}

	async function save() {
		if (saving || !bot || phase !== 'ready' || !dirty) return;
		saving = true;
		saveError = '';
		const response = await botsApi.putWriteApproval(
			workspaceId,
			bot.id,
			approvalRequest(loaded, form)
		);
		saving = false;
		if (response.code !== 0) {
			// Shown in the dialog: a toast would sit behind it.
			saveError = describeResult(response);
			return;
		}
		open = false;
		toast.success($t('writeApproval.saved'));
		onsaved?.();
	}
</script>

{#snippet footer()}
	<Button variant="secondary" onclick={() => (open = false)}>
		{$t('common.cancel')}
	</Button>
	{#if phase === 'ready'}
		<Button
			variant="primary"
			onclick={save}
			disabled={saving || !dirty}
			loading={saving}
			loadingLabel={$t('common.saving')}
			data-testid="write-approval-save"
		>
			{$t('common.save')}
		</Button>
	{/if}
{/snippet}

<Modal
	bind:open
	title={$t('writeApproval.title', { values: { name: bot?.name ?? '' } })}
	maxWidthClass="max-w-2xl"
	error={saveError || null}
	{footer}
>
	{#if phase === 'loading'}
		<StateBlock kind="loading" thing={$t('writeApproval.button')} />
	{:else if phase === 'failed'}
		<StateBlock
			kind="loadFailed"
			thing={$t('writeApproval.button')}
			message={failure || undefined}
			action={{ run: () => bot && void load(bot) }}
		/>
	{:else}
		<div class="space-y-4">
			<p class="text-support text-fg-muted">{$t('writeApproval.lead')}</p>
			<div
				class="flex items-start justify-between gap-4 rounded-card border border-line bg-surface p-4"
			>
				<div class="min-w-0">
					<p class="text-support font-medium text-fg">{$t('writeApproval.default')}</p>
					<p class="mt-0.5 text-meta text-fg-muted">{$t('writeApproval.defaultHelp')}</p>
				</div>
				<div class="shrink-0 pt-0.5">
					<Switch
						checked={form.default}
						aria-label={$t('writeApproval.default')}
						data-testid="write-approval-default"
						onchange={(event) => (form = { ...form, default: event.currentTarget.checked })}
					/>
				</div>
			</div>

			<div class="space-y-2">
				<p class="text-support font-medium text-fg">{$t('writeApproval.projects')}</p>
				{#if projects.length === 0}
					<p class="text-support text-fg-muted">{$t('writeApproval.noProjects')}</p>
				{:else}
					<div class="max-h-72 overflow-y-auto rounded-card border border-line bg-raised">
						<table class="min-w-full divide-y divide-line">
							<tbody class="divide-y divide-line">
								{#each projects as project (project.id)}
									<tr>
										<td class="px-3 py-2.5 text-support text-fg">
											<span class="mr-2 font-mono text-meta text-fg-muted">{project.key}</span>
											<span class="font-medium">{project.name}</span>
										</td>
										<td class="w-48 px-3 py-2 text-right">
											<Select
												label={$t('writeApproval.choiceFor', {
													values: { name: project.name }
												})}
												labelHidden
												density="compact"
												testId="write-approval-project"
												value={(form.projects[project.id] ?? 'inherit') as ProjectChoice}
												options={choiceOptions}
												onchange={(next) => {
													form = withProjectChoice(
														form,
														project.id,
														isProjectChoice(next) ? next : 'inherit'
													);
												}}
											/>
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
					</div>
				{/if}
			</div>
		</div>
	{/if}
</Modal>
