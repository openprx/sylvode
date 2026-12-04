<svelte:options runes />

<script lang="ts">
	import { untrack } from 'svelte';
	import { t } from 'svelte-i18n';
	import { sprintsApi, type Sprint } from '#lib/api/sprints.js';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import CycleFields from './CycleFields.svelte';
	import { focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import { data } from './page-api';
	import { suggestedDates } from './page-state';

	let {
		project,
		sprints,
		source,
		mode,
		onclose,
		onsave
	}: {
		project: string;
		sprints: Sprint[];
		source?: Sprint;
		mode: 'edit' | 'create' | 'replan';
		onclose: () => void;
		onsave: (cycle: Sprint) => void;
	} = $props();
	const initial = untrack(() => {
		const dates = suggestedDates(sprints);
		return {
			name:
				mode === 'edit'
					? (source?.name ?? '')
					: mode === 'replan'
						? $t('cyclePage.nextName', { values: { name: source?.name ?? '' } })
						: '',
			start: mode === 'edit' ? (source?.start_date ?? '') : dates.start_date,
			end: mode === 'edit' ? (source?.end_date ?? '') : dates.end_date,
			description: source?.description ?? ''
		};
	});
	let name = $state(initial.name),
		start = $state(initial.start),
		end = $state(initial.end),
		description = $state(initial.description);
	let busy = $state(false),
		error = $state('');
	let nameError = $state('');
	async function save(event: SubmitEvent) {
		event.preventDefault();
		if (busy) return;
		if (!name.trim()) {
			nameError = $t('cycles.enterName');
			void focusFirstInvalid();
			return;
		}
		busy = true;
		error = '';
		const payload = {
			name: name.trim(),
			start_date: start,
			end_date: end,
			description: description.trim()
		};
		try {
			const result =
				mode === 'edit' && source
					? await sprintsApi.update(source.id, payload)
					: await sprintsApi.create(project, payload);
			if (result.error_code === 'sprint_name_taken') {
				nameError = $t('cycles.error.nameTaken');
				void focusFirstInvalid();
				return;
			}
			onsave(data(result));
		} catch (e) {
			error = String(e instanceof Error ? e.message : e);
		} finally {
			busy = false;
		}
	}
	let visible = $state(true);
	function dismiss(next: boolean) {
		if (!busy) visible = next;
	}
</script>

<Modal
	bind:open={() => visible, dismiss}
	title={$t(
		mode === 'edit' ? 'cycles.edit' : mode === 'replan' ? 'cyclePage.replan' : 'cyclePage.create'
	)}
	{error}
	onclose={() => {
		if (!busy) onclose();
	}}
>
	<form class="grid gap-4" onsubmit={save}>
		{#if mode === 'replan'}<p>{$t('cyclePage.replanHelp')}</p>{/if}
		<CycleFields
			bind:name
			bind:start
			bind:end
			disabled={busy}
			{nameError}
			onnameinput={() => (nameError = '')}
		/>
		<label class="grid gap-1 text-support font-medium text-fg"
			>{$t('cycles.description')}<textarea
				class="rounded-control border border-input bg-field p-2 text-label font-normal text-fg"
				disabled={busy}
				bind:value={description}></textarea></label
		>
		<div class="flex justify-end gap-2">
			<Button disabled={busy} onclick={onclose}>{$t('common.cancel')}</Button><Button
				type="submit"
				variant="primary"
				loading={busy}>{$t(mode === 'edit' ? 'common.save' : 'cyclePage.create')}</Button
			>
		</div>
	</form>
</Modal>
