<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { AlertTriangle, KeyRound, Shield } from '@lucide/svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import { formPermissionActions } from '#lib/forms/page-constants.js';
	import type { FormRecordScope } from '#lib/forms/page-types.js';
	import { permissionActionLabel, permissionFieldList } from '#lib/forms/permission-drafts.js';
	import { selectValue } from '#lib/forms/record-format.js';
	import { SECRET_REVEAL_ROLES } from '#lib/forms/secret.js';
	import { fieldLabel } from '#lib/forms/field-options.js';
	import { getFormsPageContext } from '#lib/forms/state/context.js';

	const fp = getFormsPageContext();
	const s = fp.state;
	const {
		saveMemberPermissions,
		setMemberPermission,
		setMemberRecordScope,
		setMemberFieldRead,
		setMemberFieldWrite,
		setReveal
	} = fp.permissions;
</script>

<section class="rounded-card border border-line bg-raised p-4" data-form-mode="permissions">
	<div class="mb-3 flex flex-col gap-2 sm:flex-row sm:items-center sm:justify-between">
		<div>
			<div class="flex items-center gap-2">
				<Shield class="h-4 w-4 text-fg-muted" aria-hidden="true" />

				<h3 class="text-body font-semibold text-fg">
					{$t('forms.permissions')}
				</h3>
			</div>

			<p class="mt-1 text-support text-fg-muted">
				{$t('forms.permissionsDescription')}
			</p>
		</div>

		<Button
			variant="primary"
			size="sm"
			loading={s.permissionsSaving}
			onclick={saveMemberPermissions}>{$t('forms.savePermissions')}</Button
		>
	</div>

	{#if s.permissionsLoading}
		<p class="text-support text-fg-muted">{$t('common.loading')}</p>
	{:else}
		<div class="grid gap-3 lg:grid-cols-[180px_minmax(0,1fr)]">
			<div class="rounded-card border border-line bg-nav p-3 text-support">
				<p class="font-medium text-fg">{$t('roles.member')}</p>

				<p class="mt-1 text-meta text-fg-muted">
					{$t('forms.memberPermissionHint')}
				</p>
			</div>

			<div class="grid gap-2 sm:grid-cols-2 xl:grid-cols-3">
				{#each formPermissionActions as action, index (index)}
					<label
						class="flex min-h-12 items-center gap-2 rounded-control border border-line px-3 py-2 text-support text-fg"
					>
						<input
							type="checkbox"
							class="h-4 w-4 rounded border-input accent-primary"
							checked={s.memberPermissionDraft[action]}
							onchange={(event) =>
								setMemberPermission(
									action,
									event.currentTarget instanceof HTMLInputElement
										? event.currentTarget.checked
										: false
								)}
						/>

						<span>{permissionActionLabel(action)}</span>
					</label>
				{/each}
			</div>

			<label
				class="rounded-control border border-line px-3 py-2 text-support text-fg lg:col-span-2"
			>
				<span class="block text-meta font-medium text-fg-muted">{$t('forms.recordScope')}</span>

				<select
					value={s.memberRecordScopeDraft}
					onchange={(event) => setMemberRecordScope(selectValue(event) as FormRecordScope)}
					class="mt-2 w-full max-w-xs rounded-control border border-input bg-field px-3 py-2 text-label text-fg"
				>
					<option value="all">{$t('forms.recordScopeAll')}</option>
					<option value="owned">{$t('forms.recordScopeOwned')}</option>
				</select>

				<span class="mt-1 block text-meta text-fg-muted">{$t('forms.recordScopeHint')}</span>
			</label>

			<div class="lg:col-span-2 rounded-card border border-line px-3 py-2 text-support">
				<div class="flex flex-col gap-1 sm:flex-row sm:items-center sm:justify-between">
					<div>
						<p class="text-meta font-medium text-fg-muted">
							{$t('forms.fieldPermissions')}
						</p>

						<p class="text-meta text-fg-muted">
							{$t('forms.fieldPermissionsHint')}
						</p>
					</div>

					<div class="flex gap-3 text-meta text-fg-muted">
						<span
							data-field-read-denied-count={s.fields.filter(
								(field) => s.memberFieldReadDraft[field.key] === false
							).length}
						>
							{$t('forms.fieldReadDeniedCount', {
								values: {
									count: s.fields.filter((field) => s.memberFieldReadDraft[field.key] === false)
										.length
								}
							})}
						</span>

						<span
							data-field-write-denied-count={s.fields.filter(
								(field) => s.memberFieldWriteDraft[field.key] === false
							).length}
						>
							{$t('forms.fieldWriteDeniedCount', {
								values: {
									count: s.fields.filter((field) => s.memberFieldWriteDraft[field.key] === false)
										.length
								}
							})}
						</span>
					</div>
				</div>

				<div class="mt-3 grid gap-2 md:grid-cols-2" data-permission-effect-summary>
					<div
						class="rounded-card border border-line bg-warning-soft px-3 py-2"
						data-permission-effect-hidden-fields={s.memberHiddenFieldLabels.join('|')}
					>
						<div class="flex items-center gap-2">
							<AlertTriangle class="h-4 w-4 text-warning" aria-hidden="true" />

							<p class="text-meta font-medium text-warning">
								{$t('forms.hiddenFieldEffect')}
							</p>
						</div>

						<p class="mt-1 text-meta text-warning">
							{permissionFieldList(s.memberHiddenFieldLabels)}
						</p>

						<p class="mt-1 text-meta text-warning">
							{$t('forms.hiddenFieldEffectHint')}
						</p>
					</div>

					<div
						class="rounded-card border border-line bg-nav px-3 py-2"
						data-permission-effect-locked-fields={s.memberLockedFieldLabels.join('|')}
					>
						<div class="flex items-center gap-2">
							<Shield class="h-4 w-4 text-fg-muted" aria-hidden="true" />

							<p class="text-meta font-medium text-fg-muted">
								{$t('forms.lockedFieldEffect')}
							</p>
						</div>

						<p class="mt-1 text-meta text-fg">
							{permissionFieldList(s.memberLockedFieldLabels)}
						</p>

						<p class="mt-1 text-meta text-fg-muted">
							{$t('forms.lockedFieldEffectHint')}
						</p>
					</div>
				</div>

				<div class="mt-3 grid gap-2">
					{#each s.fields as field (field.key)}
						<div
							class="grid min-h-10 grid-cols-[minmax(0,1fr)_auto_auto] items-center gap-3 rounded-card border border-line px-3 py-2 text-support text-fg"
						>
							<span class="min-w-0 truncate">{field.label ?? field.key}</span>

							<label class="flex items-center gap-2 text-meta">
								<input
									type="checkbox"
									class="h-4 w-4 rounded border-input accent-primary"
									checked={s.memberFieldReadDraft[field.key] ?? true}
									data-field-read-permission={field.key}
									onchange={(event) =>
										setMemberFieldRead(
											field.key,
											event.currentTarget instanceof HTMLInputElement
												? event.currentTarget.checked
												: false
										)}
								/>

								<span>{$t('forms.fieldRead')}</span>
							</label>

							<label class="flex items-center gap-2 text-meta">
								<input
									type="checkbox"
									class="h-4 w-4 rounded border-input accent-primary"
									checked={s.memberFieldWriteDraft[field.key] ?? true}
									data-field-write-permission={field.key}
									onchange={(event) =>
										setMemberFieldWrite(
											field.key,
											event.currentTarget instanceof HTMLInputElement
												? event.currentTarget.checked
												: false
										)}
								/>

								<span>{$t('forms.fieldWrite')}</span>
							</label>
						</div>
					{/each}
				</div>
			</div>
		</div>

		{#if s.canEditReveal && s.secretFields.length > 0}
			<div
				class="mt-3 rounded-card border border-line px-3 py-2 text-support"
				data-permission-reveal-section
			>
				<div class="flex items-center gap-2">
					<KeyRound class="h-4 w-4 text-fg-muted" aria-hidden="true" />
					<p class="text-meta font-medium text-fg-muted">
						{$t('lowcode.forms.secret.permissions.revealTitle')}
					</p>
				</div>
				<p class="mt-1 text-meta text-fg-muted">
					{$t('lowcode.forms.secret.permissions.revealHint')}
				</p>
				<div
					class="mt-2 flex items-start gap-2 rounded-card border border-line bg-warning-soft px-3 py-2"
					data-permission-reveal-warning
				>
					<AlertTriangle class="mt-0.5 h-4 w-4 shrink-0 text-warning" aria-hidden="true" />
					<p class="text-meta text-warning">
						{$t('lowcode.forms.secret.permissions.revealWarning')}
					</p>
				</div>

				<div class="mt-3 grid gap-2">
					{#each s.secretFields as field (field.key)}
						<div
							class="grid min-h-10 grid-cols-[minmax(0,1fr)_auto] items-center gap-3 rounded-card border border-line px-3 py-2 text-support text-fg sm:grid-cols-[minmax(0,1fr)_auto_auto_auto]"
							data-permission-reveal-field={field.key}
						>
							<span class="min-w-0 truncate">{fieldLabel(field)}</span>

							{#each SECRET_REVEAL_ROLES as role (role)}
								<label class="flex items-center gap-2 text-meta">
									<input
										type="checkbox"
										class="h-4 w-4 rounded border-input accent-primary"
										checked={s.fieldRevealDraft[role][field.key] === true}
										data-field-reveal-permission={`${role}:${field.key}`}
										onchange={(event) =>
											setReveal(
												role,
												field.key,
												event.currentTarget instanceof HTMLInputElement
													? event.currentTarget.checked
													: false
											)}
									/>

									<span
										>{$t('lowcode.forms.secret.permissions.reveal')} · {$t(
											`lowcode.forms.secret.permissions.role.${role}`
										)}</span
									>
								</label>
							{/each}
						</div>
					{/each}
				</div>
			</div>
		{/if}

		{#if s.formPermissions}
			<div class="mt-3 rounded-control bg-nav px-3 py-2 text-meta text-fg-muted">
				{$t('forms.currentEffectiveRole', {
					values: {
						role: ['owner', 'admin', 'member', 'user'].includes(s.formPermissions.effective.role)
							? $t(`roles.${s.formPermissions.effective.role}`)
							: s.formPermissions.effective.role
					}
				})} · {formPermissionActions
					.filter((action) => s.formPermissions?.effective.actions[action])
					.map(permissionActionLabel)
					.join(' / ')} · {$t(`forms.recordScopes.${s.formPermissions.effective.record_scope}`)}
			</div>
		{/if}
	{/if}
</section>
