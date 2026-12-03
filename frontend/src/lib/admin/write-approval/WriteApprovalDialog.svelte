<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { botsApi, type Bot } from '#lib/api/bots.js';
	import { projectsApi, type Project } from '#lib/api/projects.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import Modal from '#lib/components/Modal.svelte';
	import { toast } from '#lib/stores/toast.js';
	import {
		PROJECT_CHOICES,
		approvalRequest,
		formFromApproval,
		isProjectChoice,
		withProjectChoice,
		type ApprovalForm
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
		if (saving || !bot || phase !== 'ready') return;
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
	<button
		type="button"
		onclick={() => (open = false)}
		class="rounded-control border border-fg px-4 py-2 text-label text-fg hover:bg-surface"
	>
		{$t('common.cancel')}
	</button>
	{#if phase === 'ready'}
		<button
			type="button"
			onclick={save}
			disabled={saving}
			data-testid="write-approval-save"
			class="rounded-control rf-filled bg-primary px-4 py-2 text-label text-on-primary disabled:bg-surface disabled:text-fg-muted disabled:cursor-not-allowed"
		>
			{saving ? $t('common.saving') : $t('common.save')}
		</button>
	{/if}
{/snippet}

<Modal
	bind:open
	title={$t('writeApproval.title', { values: { name: bot?.name ?? '' } })}
	maxWidthClass="max-w-2xl"
	{footer}
>
	{#if phase === 'loading'}
		<p class="text-support text-fg-muted">{$t('common.loading')}</p>
	{:else if phase === 'failed'}
		<p class="text-support text-danger" role="alert">{failure}</p>
	{:else}
		<div class="space-y-4">
			<p class="text-support text-fg-muted">{$t('writeApproval.lead')}</p>
			<label class="flex cursor-pointer items-start gap-3 text-support text-fg">
				<input
					type="checkbox"
					checked={form.default}
					data-testid="write-approval-default"
					onchange={(event) => (form = { ...form, default: event.currentTarget.checked })}
					class="mt-0.5 h-4 w-4 border-input accent-primary"
				/>
				<span>
					<span class="block font-medium">{$t('writeApproval.default')}</span>
					<span class="block text-meta text-fg-muted">{$t('writeApproval.defaultHelp')}</span>
				</span>
			</label>

			<div>
				<p class="mb-1 text-support font-medium text-fg">{$t('writeApproval.projects')}</p>
				{#if projects.length === 0}
					<p class="text-support text-fg-muted">{$t('writeApproval.noProjects')}</p>
				{:else}
					<div class="max-h-72 overflow-y-auto rounded-control border border-line">
						<table class="min-w-full divide-y divide-line">
							<tbody class="divide-y divide-line">
								{#each projects as project (project.id)}
									<tr>
										<td class="px-3 py-2 text-support text-fg">
											<span class="font-mono text-meta text-fg-muted">{project.key}</span>
											{project.name}
										</td>
										<td class="px-3 py-2 text-right">
											<select
												aria-label={$t('writeApproval.choiceFor', {
													values: { name: project.name }
												})}
												data-testid="write-approval-project"
												value={form.projects[project.id] ?? 'inherit'}
												onchange={(event) => {
													const next = event.currentTarget.value;
													form = withProjectChoice(
														form,
														project.id,
														isProjectChoice(next) ? next : 'inherit'
													);
												}}
												class="rounded-control border border-input bg-field px-2 py-1 text-label text-fg"
											>
												{#each PROJECT_CHOICES as choice (choice)}
													<option value={choice}>{$t(`writeApproval.choice.${choice}`)}</option>
												{/each}
											</select>
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
					</div>
				{/if}
			</div>
			{#if saveError}
				<p class="text-support text-danger" role="alert">{saveError}</p>
			{/if}
		</div>
	{/if}
</Modal>
