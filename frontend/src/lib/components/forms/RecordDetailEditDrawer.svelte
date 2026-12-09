<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { FileText, FileUp, Pencil, X } from '@lucide/svelte';
	import { apiClient } from '#lib/api/client.js';
	import {
		formsApi,
		type FormAttachment,
		type FormField,
		type FormFieldErrorItem,
		type FormPermissions,
		type FormRecordDetail,
		type UniversalForm
	} from '#lib/api/forms.js';
	import type { WorkspaceMember } from '#lib/api/members.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { directoryName } from '#lib/people/display.js';
	import { toast } from '#lib/stores/toast.js';
	import { uploadUrl } from '#lib/utils/upload.js';
	import Button from '#lib/ui/button/Button.svelte';
	import DialogFeedbackBar from '#lib/ui/dialog/DialogFeedbackBar.svelte';
	import { focusFirstInvalid } from '#lib/ui/form/field-errors.svelte.js';
	import {
		registerDialogFeedback,
		type DialogFeedbackTone
	} from '#lib/ui/foundations/dialog-feedback.js';
	import AddressInput from './AddressInput.svelte';
	import FieldErrorList from './FieldErrorList.svelte';
	import FieldValue from './FieldValue.svelte';
	import ImageGalleryInput from './ImageGalleryInput.svelte';
	import RelationPicker from './RelationPicker.svelte';
	import SecretFieldInput from './SecretFieldInput.svelte';
	import {
		attachmentAcceptAttr,
		attachmentContentType,
		attachmentStorageName
	} from '#lib/forms/attachment-files.js';
	import {
		conflictFields,
		managedInput,
		rows,
		strings,
		transitionActorAllowed,
		type CommerceCapabilities
	} from '#lib/forms/commerce.js';
	import { fieldHiddenByCondition, fieldReadOnlyByCondition } from '#lib/forms/field-conditions.js';
	import type { FieldDisplayContext } from '#lib/forms/field-display.js';
	import { errorsByField, validationErrorsOf } from '#lib/forms/field-errors.js';
	import {
		fieldLabel,
		fieldOptions,
		fieldPlaceholder,
		fieldType,
		optionArchived,
		optionDescription,
		optionDisabled,
		optionDisplayLabel,
		recordSelectOptions
	} from '#lib/forms/field-options.js';
	import { fieldInputHints } from '#lib/forms/field-rules.js';
	import { draftValueForField } from '#lib/forms/record-draft-values.js';
	import { inputValue, isRecord, selectValue } from '#lib/forms/record-format.js';
	import {
		clearedFieldPayload,
		draftValueFromRecordValue,
		isMissingRequiredValue,
		recordValueFromDraftValue,
		titleForSave
	} from '#lib/forms/record-values.js';

	interface Props {
		open: boolean;
		workspaceId: string;
		projectId: string;
		form: UniversalForm;
		record: FormRecordDetail;
		fields: FormField[];
		members: WorkspaceMember[];
		caps: CommerceCapabilities;
		permissions: FormPermissions | null;
		attachments: FormAttachment[];
		fieldCtx: FieldDisplayContext;
		onclose: () => void;
		onsaved: () => void | Promise<void>;
	}

	let {
		open,
		workspaceId,
		projectId,
		form,
		record,
		fields,
		members,
		caps,
		permissions,
		attachments,
		fieldCtx,
		onclose,
		onsaved
	}: Props = $props();

	let titleDraft = $state('');
	let draft = $state<Record<string, unknown>>({});
	let loadedDraft = $state<Record<string, unknown>>({});
	let fieldErrors = $state<Record<string, FormFieldErrorItem[]>>({});
	let submitting = $state(false);
	let uploading = $state<string[]>([]);
	let attachmentBusyField = $state<string | null>(null);
	let localAttachments = $state<FormAttachment[]>([]);
	let reported = $state<{ message: string; tone: DialogFeedbackTone } | null>(null);

	const isAdmin = $derived(
		permissions?.effective.role === 'owner' || permissions?.effective.role === 'admin'
	);

	$effect(() => {
		if (!open) return;
		titleDraft = record.title;
		const nextDraft = Object.fromEntries(
			fields.map((field) => [field.key, draftValueForField(field, record)])
		);
		draft = nextDraft;
		loadedDraft = JSON.parse(JSON.stringify(nextDraft)) as Record<string, unknown>;
		fieldErrors = {};
		localAttachments = attachments.filter((item) => !item.archived_at);
		reported = null;
	});

	$effect(() => {
		if (!open) return;
		return registerDialogFeedback({
			show: (message, tone) => {
				if (tone === 'warning' && reported?.tone === 'danger') return;
				reported = { message, tone };
			}
		});
	});

	function onWindowKeydown(event: KeyboardEvent) {
		if (!open) return;
		if (event.key === 'Escape') {
			event.preventDefault();
			onclose();
		}
	}

	function setDraftValue(fieldKey: string, value: unknown) {
		draft = { ...draft, [fieldKey]: value };
	}

	function draftString(fieldKey: string): string {
		const value = draft[fieldKey];
		return typeof value === 'string' ? value : '';
	}

	function draftArray(fieldKey: string): string[] {
		const value = draft[fieldKey];
		return Array.isArray(value)
			? value.filter((item): item is string => typeof item === 'string')
			: [];
	}

	function isDraftOptionSelected(fieldKey: string, option: string): boolean {
		return draftArray(fieldKey).includes(option);
	}

	function toggleDraftOption(fieldKey: string, option: string, checked: boolean) {
		const current = draftArray(fieldKey);
		setDraftValue(
			fieldKey,
			checked
				? Array.from(new Set([...current, option]))
				: current.filter((item) => item !== option)
		);
	}

	function optionDisabledForSingle(field: FormField, option: string): boolean {
		return (
			(optionDisabled(field, option) || optionArchived(field, option)) &&
			draftString(field.key) !== option
		);
	}

	function optionDisabledForMulti(field: FormField, option: string): boolean {
		return (
			(optionDisabled(field, option) || optionArchived(field, option)) &&
			!isDraftOptionSelected(field.key, option)
		);
	}

	function canSelectState(field: FormField, option: string): boolean {
		const transitions = field.extra?.transitions;
		if (!Array.isArray(transitions)) return true;
		const current = record.values[field.key];
		if (option === current) return true;
		const role = permissions?.effective.role;
		return rows(transitions).some(
			(step) =>
				step.to === option &&
				strings(step.from).includes(String(current)) &&
				transitionActorAllowed(step, fields, role, Boolean(record.owned_by_me))
		);
	}

	function memberFieldHidden(field: FormField): boolean {
		return permissions?.effective.fields?.[field.key]?.read === false;
	}

	function memberFieldLocked(field: FormField): boolean {
		return permissions?.effective.fields?.[field.key]?.write === false;
	}

	function memberLabel(userId: string | null | undefined): string {
		if (!userId) return '';
		const member = members.find((item) => item.user_id === userId);
		return member?.name?.trim() || member?.email?.trim() || '';
	}

	function galleryBusy(key: string, busy: boolean) {
		uploading = busy ? [...uploading, key] : uploading.filter((item) => item !== key);
	}

	function attachmentUrl(field: FormField): string {
		const value = draft[field.key];
		if (typeof value === 'string') return value.trim();
		if (isRecord(value) && typeof value.url === 'string') return value.url.trim();
		return '';
	}

	async function uploadAttachmentFile(field: FormField, event: Event) {
		const input = event.currentTarget as HTMLInputElement;
		const file = input.files?.[0];
		input.value = '';
		if (!file) return;

		attachmentBusyField = field.key;
		try {
			const formData = new FormData();
			formData.append('file', file);
			const headers = new Headers();
			const token = apiClient.getToken();
			if (token) headers.set('Authorization', `Bearer ${token}`);

			const uploadRes = await fetch(uploadUrl(workspaceId, projectId), {
				method: 'POST',
				headers,
				body: formData
			});
			const uploaded = (await uploadRes.json()) as {
				code?: number;
				message?: string;
				data?: { url?: string; filename?: string; thumbnail_url?: string };
			};
			if (uploaded.code !== 0 || !uploaded.data?.url) {
				toast.error(describeResult(uploaded, $t('toast.uploadFail')));
				return;
			}

			const storageName = attachmentStorageName(
				file.name || (field.type === 'image' ? `${field.key}.png` : `${field.key}.bin`)
			);
			const created = await formsApi.createAttachment(form.id, {
				field_key: field.key,
				record_id: record.id,
				file_name: file.name || storageName,
				content_type: file.type || attachmentContentType(storageName, field),
				byte_size: file.size,
				storage_key: `form-records/${record.id}/${field.key}/server-upload-${Date.now()}-${uploaded.data.filename || storageName}`,
				url: uploaded.data.url,
				thumbnail_url: uploaded.data.thumbnail_url
			});
			if (created.code !== 0 || !created.data) {
				toast.error(describeResult(created));
				return;
			}
			localAttachments = [created.data, ...localAttachments];
			setDraftValue(field.key, created.data.url);
			toast.success($t('forms.attachmentLinked'));
		} catch {
			toast.error($t('toast.uploadFail'));
		} finally {
			attachmentBusyField = null;
		}
	}

	function buildValues(): Record<string, unknown> {
		const values: Record<string, unknown> = {};
		const existingValues = record.values;

		for (const field of fields) {
			if (managedInput(field, caps, isAdmin, true)) continue;
			if (fieldHiddenByCondition(field, draft)) continue;

			const value = recordValueFromDraftValue(field, draft[field.key], {
				relationTarget: () => undefined,
				member: (userId) => members.find((item) => item.user_id === userId),
				existingValue: existingValues[field.key]
			});

			const original =
				field.key in loadedDraft
					? loadedDraft[field.key]
					: draftValueFromRecordValue(field, existingValues[field.key]);

			if (JSON.stringify(draft[field.key]) === JSON.stringify(original)) continue;

			if (field.type === 'relation' && field.relation?.cardinality === 'many') {
				const before: string[] = Array.isArray(original) ? original : [];
				const after: string[] = Array.isArray(value) ? value : [];
				const add = after.filter((id) => !before.includes(id));
				const remove = before.filter((id) => !after.includes(id));
				if (add.length || remove.length) values[field.key] = { add, remove };
				continue;
			}

			if (isMissingRequiredValue(field, value)) {
				throw new Error($t('forms.fieldRequired', { values: { field: fieldLabel(field) } }));
			}

			if (value === undefined) {
				const cleared = clearedFieldPayload(true, existingValues[field.key]);
				if (cleared === null) values[field.key] = null;
				continue;
			}

			values[field.key] = value;
		}

		return values;
	}

	async function handleSave() {
		let values: Record<string, unknown>;
		try {
			values = buildValues();
		} catch (error) {
			toast.error(error instanceof Error ? error.message : $t('forms.invalidRecordValues'));
			return;
		}

		submitting = true;
		const response = await formsApi.updateRecord(record.id, {
			title: titleForSave(titleDraft, record.title),
			values,
			expected_updated_at: record.updated_at,
			source: { type: 'web', route: 'record_detail' }
		});
		submitting = false;

		if (response.code !== 0 || !response.data) {
			const errors =
				validationErrorsOf(response) ??
				conflictFields(response, fields, form.schema.unique, values, record.id);
			if (!errors?.length) {
				fieldErrors = {};
				toast.error(describeResult(response));
				return;
			}
			fieldErrors = errorsByField(errors);
			toast.error($t('lowcode.forms.validationFailed', { values: { count: errors.length } }));
			void focusFirstInvalid();
			return;
		}

		fieldErrors = {};
		toast.success($t('forms.recordUpdated'));
		onclose();
		await onsaved();
	}
</script>

<svelte:window onkeydown={onWindowKeydown} />

{#if open}
	<div
		class="fixed inset-0 z-40 flex justify-end bg-scrim"
		data-record-editor-drawer
		role="dialog"
		aria-modal="true"
		aria-labelledby="record-detail-editor-title"
	>
		<button
			type="button"
			class="absolute inset-0 cursor-default"
			aria-hidden="true"
			tabindex="-1"
			onclick={onclose}
		></button>

		<section
			class="relative z-10 flex h-full w-full max-w-3xl flex-col overflow-y-auto bg-overlay p-4 shadow-sheet"
		>
			<div class="mb-3 flex items-center justify-between gap-3">
				<h3 id="record-detail-editor-title" class="text-body font-semibold text-fg">
					{$t('forms.editRecord')}
				</h3>

				<Button size="sm" variant="secondary" onclick={onclose}>
					<X class="mr-2 h-4 w-4" aria-hidden="true" />
					{$t('common.cancel')}
				</Button>
			</div>

			{#if reported}
				<div class="mb-3">
					<DialogFeedbackBar
						message={reported.message}
						tone={reported.tone}
						ondismiss={() => (reported = null)}
					/>
				</div>
			{/if}

			<div class="grid gap-3 md:grid-cols-2">
				<label class="space-y-1 md:col-span-2">
					<span class="text-support font-medium text-fg">{$t('forms.ux.recordTitleOptional')}</span>
					<input
						class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
						bind:value={titleDraft}
						placeholder={$t('forms.ux.recordTitleOptionalPlaceholder')}
					/>
				</label>

				{#each fields as field (field.key)}
					<svelte:element
						this={['secret', 'address', 'relation', 'image', 'attachment', 'multi_select'].includes(
							fieldType(field)
						) || managedInput(field, caps, isAdmin, true)
							? 'div'
							: 'label'}
						class="space-y-1 {fieldType(field) === 'textarea' ||
						fieldType(field) === 'rich_text' ||
						fieldType(field) === 'child_table'
							? 'md:col-span-2'
							: ''} {fieldHiddenByCondition(field, draft) ? 'hidden' : ''}"
						data-record-edit-field={field.key}
					>
						<span class="flex flex-wrap items-center gap-2 text-support font-medium text-fg">
							<span>{fieldLabel(field)}</span>
							{#if field.required}<span class="text-danger">*</span>{/if}
							{#if memberFieldHidden(field)}
								<span
									class="rounded-control bg-warning-soft px-1.5 py-0.5 text-caption font-medium text-warning"
									>{$t('forms.fieldHiddenBadge')}</span
								>
							{/if}
							{#if memberFieldLocked(field)}
								<span
									class="rounded-control bg-surface px-1.5 py-0.5 text-caption font-medium text-fg-muted"
									>{$t('forms.fieldLockedBadge')}</span
								>
							{/if}
						</span>

						{#if managedInput(field, caps, isAdmin, true)}
							<FieldValue {field} value={record.values[field.key]} ctx={fieldCtx} variant="panel" />
						{:else if field.type === 'address' && caps.address}
							<AddressInput
								{field}
								value={draft[field.key]}
								disabled={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
								onchange={(next) => setDraftValue(field.key, next)}
							/>
						{:else if field.type === 'image' && field.extra?.multiple === true && caps.gallery}
							<ImageGalleryInput
								project={projectId}
								value={draft[field.key]}
								disabled={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
								onchange={(next) => setDraftValue(field.key, next)}
								onbusy={(b) => galleryBusy(field.key, b)}
							/>
						{:else if fieldType(field) === 'boolean'}
							<input
								type="checkbox"
								checked={Boolean(draft[field.key])}
								disabled={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
								onchange={(event) =>
									setDraftValue(
										field.key,
										event.currentTarget instanceof HTMLInputElement
											? event.currentTarget.checked
											: false
									)}
								class="h-5 w-5 rounded border-input accent-primary"
							/>
						{:else if fieldType(field) === 'single_select'}
							<select
								value={draftString(field.key)}
								disabled={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
								onchange={(event) => setDraftValue(field.key, selectValue(event))}
								class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
							>
								{#if !Array.isArray(field.extra?.transitions)}
									<option value="">{$t('forms.selectPlaceholder')}</option>
								{/if}
								{#each recordSelectOptions(field, draft) as option, idx (idx)}
									<option
										value={option}
										disabled={optionDisabledForSingle(field, option) ||
											!canSelectState(field, option)}
									>
										{optionDisplayLabel(field, option)}
									</option>
								{/each}
							</select>
						{:else if fieldType(field) === 'multi_select' && fieldOptions(field).length > 0}
							<div class="grid gap-2 rounded-control border border-input bg-field p-2 text-support">
								{#each recordSelectOptions(field, draft) as option, idx (idx)}
									<label class="flex items-start gap-2 text-fg">
										<input
											type="checkbox"
											class="h-4 w-4 rounded border-input accent-primary"
											checked={isDraftOptionSelected(field.key, option)}
											disabled={fieldReadOnlyByCondition(field, draft) ||
												memberFieldLocked(field) ||
												optionDisabledForMulti(field, option)}
											onchange={(event) =>
												toggleDraftOption(
													field.key,
													option,
													event.currentTarget instanceof HTMLInputElement
														? event.currentTarget.checked
														: false
												)}
										/>
										<span class="min-w-0">
											<span class="block">{optionDisplayLabel(field, option)}</span>
											{#if optionDescription(field, option)}
												<span class="block text-meta text-fg-muted"
													>{optionDescription(field, option)}</span
												>
											{/if}
										</span>
									</label>
								{/each}
							</div>
						{:else if field.type === 'relation' && field.relation?.form_key}
							<RelationPicker
								formId={form.id}
								{field}
								value={draft[field.key]}
								stored={record.values[field.key]}
								disabled={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
								onchange={(next) => setDraftValue(field.key, next)}
							/>
						{:else if fieldType(field) === 'child_table'}
							<div
								class="rounded-card border border-line bg-nav px-3 py-2 text-support text-fg-muted"
							>
								{$t('forms.childRecords')}
							</div>
						{:else if fieldType(field) === 'member'}
							<select
								value={draftString(field.key)}
								disabled={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
								onchange={(event) => setDraftValue(field.key, selectValue(event))}
								class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
							>
								<option value="">{$t('forms.selectMemberPlaceholder')}</option>
								{#each members as member (member.user_id)}
									<option value={member.user_id}>{directoryName(member, $t)}</option>
								{/each}
							</select>
						{:else if ['attachment', 'image'].includes(fieldType(field))}
							{@const fieldItems = localAttachments.filter((a) => a.field_key === field.key)}
							<div class="space-y-2">
								<input
									type="url"
									class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
									value={attachmentUrl(field)}
									placeholder={fieldPlaceholder(field) || $t('forms.attachmentUrlPlaceholder')}
									readonly={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
									oninput={(event) => setDraftValue(field.key, inputValue(event))}
								/>
								<label
									class="inline-flex cursor-pointer items-center rounded-control border border-input px-3 py-1.5 text-support font-medium text-fg hover:bg-surface"
								>
									<FileUp class="mr-2 h-4 w-4" aria-hidden="true" />
									{attachmentBusyField === field.key
										? $t('common.loading')
										: $t('forms.attachmentChooseFile')}
									<input
										type="file"
										class="sr-only"
										accept={attachmentAcceptAttr(field)}
										disabled={fieldReadOnlyByCondition(field, draft) ||
											memberFieldLocked(field) ||
											attachmentBusyField === field.key}
										onchange={(event) => void uploadAttachmentFile(field, event)}
									/>
								</label>
								{#if fieldItems.length > 0}
									<div class="space-y-1.5">
										{#each fieldItems as item (item.id)}
											<div
												class="flex items-center gap-2 rounded-card border border-line bg-nav px-3 py-1.5 text-meta"
											>
												<FileText class="h-4 w-4 shrink-0 text-fg-muted" aria-hidden="true" />
												<span class="truncate text-fg">{item.file_name}</span>
											</div>
										{/each}
									</div>
								{/if}
							</div>
						{:else if fieldType(field) === 'textarea' || fieldType(field) === 'rich_text'}
							<textarea
								class="min-h-24 w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
								value={draftString(field.key)}
								placeholder={fieldPlaceholder(field)}
								readonly={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
								maxlength={fieldInputHints(field).maxlength}
								oninput={(event) => setDraftValue(field.key, inputValue(event))}></textarea>
						{:else if fieldType(field) === 'secret'}
							{@const marker = record.secrets?.[field.key] ?? null}
							<SecretFieldInput
								{field}
								draft={draft[field.key]}
								{marker}
								changedBy={memberLabel(marker?.updated_by)}
								disabled={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
								onchange={(next) => setDraftValue(field.key, next)}
							/>
						{:else if fieldType(field) === 'autonumber'}
							<input
								type="text"
								class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg-muted"
								value={draftString(field.key)}
								readonly
							/>
						{:else}
							<input
								type={fieldType(field) === 'date'
									? 'date'
									: fieldType(field) === 'datetime'
										? 'datetime-local'
										: fieldType(field) === 'email'
											? 'email'
											: fieldType(field) === 'phone'
												? 'tel'
												: ['amount', 'number', 'integer', 'rating', 'progress'].includes(
															fieldType(field)
													  )
													? 'number'
													: 'text'}
								step={['integer', 'rating', 'progress'].includes(fieldType(field))
									? '1'
									: ['amount', 'number'].includes(fieldType(field))
										? '0.01'
										: undefined}
								class="w-full rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
								value={draftString(field.key)}
								placeholder={fieldPlaceholder(field)}
								readonly={fieldReadOnlyByCondition(field, draft) || memberFieldLocked(field)}
								min={fieldInputHints(field).min}
								max={fieldInputHints(field).max}
								maxlength={fieldInputHints(field).maxlength}
								oninput={(event) => setDraftValue(field.key, inputValue(event))}
							/>
						{/if}

						<FieldErrorList {field} errors={fieldErrors[field.key]} />

						{#if field.help_text}
							<span class="block text-meta text-fg-muted">{field.help_text}</span>
						{/if}
					</svelte:element>
				{/each}
			</div>

			<div class="mt-4 flex justify-end">
				<Button
					variant="primary"
					disabled={uploading.length > 0 || attachmentBusyField !== null}
					loading={submitting}
					onclick={handleSave}
				>
					<Pencil class="mr-2 h-4 w-4" aria-hidden="true" />
					{$t('forms.saveRecord')}
				</Button>
			</div>
		</section>
	</div>
{/if}
