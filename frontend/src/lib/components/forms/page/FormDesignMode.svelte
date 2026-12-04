<svelte:options runes />

<script lang="ts">
	import { beforeNavigate, goto } from '$app/navigation';
	import Textarea from '#lib/ui/textarea/Textarea.svelte';
	import ConfigRows from '../ConfigRows.svelte';
	import { rows } from '#lib/forms/commerce.js';
	import { onMount } from 'svelte';
	import { t } from 'svelte-i18n';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import FormDesignerWorkspace from '#lib/components/forms/FormDesignerWorkspace.svelte';
	import { fieldTypeOptions } from '#lib/forms/page-constants.js';
	import { getFormsPageContext } from '#lib/forms/state/context.js';

	const fp = getFormsPageContext();
	const s = fp.state;
	const {
		addDesignerField,
		updateDesignerField,
		changeDesignerFieldType,
		duplicateDesignerField,
		removeDesignerField,
		moveDesignerField,
		saveDesignerSchema,
		checkDraftOnServer,
		designerDirty,
		discardDesignerChanges
	} = fp.designer;

	const unique = $derived.by(() => {
		try {
			const raw = JSON.parse(s.designerUniqueText || '[]');
			return Array.isArray(raw) ? rows(raw) : null;
		} catch {
			return null;
		}
	});
	const dirty = $derived(designerDirty());
	// With a workbench session the tab keeps the draft and the workbench warns on unload; without
	// one, leaving the page would lose it, so this component asks.
	const unguarded = $derived(dirty && !s.formsSessionKey);
	let leaving = false;

	beforeNavigate((navigation) => {
		if (!unguarded || leaving) return;
		navigation.cancel();
		const target = navigation.to?.url ?? null;
		if (navigation.type === 'leave' || target === null) return;
		void confirmAction({
			tone: 'destructive',
			title: $t('forms.dialogs.discardChanges.title'),
			body: $t('forms.leaveDesignBody'),
			confirmLabel: $t('forms.dialogs.discardChanges.confirm')
		}).then((leave) => {
			if (!leave) return;
			leaving = true;
			// eslint-disable-next-line svelte/no-navigation-without-resolve -- the target is the URL the person was already going to
			void goto(target);
		});
	});

	onMount(() => {
		const warn = (event: BeforeUnloadEvent) => {
			if (!unguarded) return;
			event.preventDefault();
			event.returnValue = '';
		};
		window.addEventListener('beforeunload', warn);
		return () => window.removeEventListener('beforeunload', warn);
	});
</script>

{#if s.selectedForm}
	<details class="rounded-card border border-line p-3">
		<summary class="cursor-pointer text-support font-medium"
			>{$t('forms.uniqueConstraints')}</summary
		>
		{#if unique}<ConfigRows
				kind="unique"
				items={unique}
				fields={s.designerFieldDrafts}
				onchange={(v) => (s.designerUniqueText = JSON.stringify(v, null, 2))}
			/>{:else}
			<Textarea
				label={$t('forms.uniqueConstraints')}
				error={$t('forms.uniqueArray')}
				bind:value={s.designerUniqueText}
			/>
		{/if}
	</details>
	<FormDesignerWorkspace
		form={s.selectedForm}
		forms={s.forms}
		caps={s.commerce}
		onValidateSchema={fp.designer.validateDraftSchema}
		fieldDrafts={s.designerFieldDrafts}
		{fieldTypeOptions}
		selectedIndex={s.selectedDesignerFieldIndex}
		selectedFieldUsage={s.selectedDesignerFieldUsage}
		selectedFieldDependencies={s.selectedDesignerFieldDependencies}
		hiddenFieldKeys={s.memberHiddenFieldKeys}
		lockedFieldKeys={s.memberLockedFieldKeys}
		usageLoading={s.designerUsageLoading}
		saving={s.designerSaving}
		{dirty}
		schemaIssues={s.designerSchemaIssues}
		checkContext={s.checkContext}
		onCheckOnServer={checkDraftOnServer}
		onSelectField={(index) => (s.selectedDesignerFieldIndex = index)}
		onAppendField={addDesignerField}
		onUpdateField={updateDesignerField}
		onChangeFieldType={changeDesignerFieldType}
		onDuplicateField={duplicateDesignerField}
		onRemoveField={removeDesignerField}
		onMoveField={moveDesignerField}
		onSave={saveDesignerSchema}
		onDiscard={discardDesignerChanges}
	/>
{/if}
