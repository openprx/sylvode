import { describeResult } from '#lib/i18n/describe.js';
import {
	type FormField,
	type FormFieldPermissionAction,
	type FormPermissionAction,
	type FormPermissions,
	type UpsertFormPermissionPolicy,
	formsApi
} from '#lib/api/forms.js';
import { toast } from '#lib/stores/toast.js';
import type { FormRecordScope } from '#lib/forms/page-types.js';
import { defaultPermissionActions } from '#lib/forms/permission-drafts.js';
import { translate } from '#lib/forms/i18n.js';
import { rolePermissionActions, roleRecordScope } from '#lib/forms/permission-drafts.js';
import { FormsController } from '#lib/forms/state/controller.js';
import { SECRET_REVEAL_ROLES, isSecretField, type SecretRevealRole } from '#lib/forms/secret.js';

type FieldPolicy = Partial<Record<FormFieldPermissionAction, boolean>>;

export class PermissionsController extends FormsController {
	loadFormPermissions = async () => {
		if (!this.s.selectedFormId) {
			this.s.formPermissions = null;
			this.s.memberPermissionDraft = defaultPermissionActions();
			this.s.memberRecordScopeDraft = 'all';
			this.s.memberFieldReadDraft = {};
			this.s.memberFieldWriteDraft = {};

			return;
		}

		this.s.permissionsLoading = true;

		const response = await formsApi.getPermissions(this.s.selectedFormId);

		this.s.permissionsLoading = false;

		if (response.code !== 0 || !response.data) {
			this.s.formPermissions = null;
			this.s.memberPermissionDraft = defaultPermissionActions();
			this.s.memberRecordScopeDraft = 'all';
			this.s.memberFieldReadDraft = this.defaultFieldReadDraft();
			this.s.memberFieldWriteDraft = this.defaultFieldWriteDraft();
			this.s.fieldRevealDraft = { owner: {}, admin: {}, member: {} };
			toast.error(describeResult(response));

			return;
		}

		this.s.formPermissions = response.data;
		this.s.memberPermissionDraft = rolePermissionActions(response.data, 'member');
		this.s.memberRecordScopeDraft = roleRecordScope(response.data, 'member');
		this.s.memberFieldReadDraft = this.roleFieldReadPermissions(response.data, 'member');
		this.s.memberFieldWriteDraft = this.roleFieldWritePermissions(response.data, 'member');
		this.s.fieldRevealDraft = this.revealDrafts(response.data);
	};

	saveMemberPermissions = async () => {
		if (!this.s.selectedForm) return;

		this.s.permissionsSaving = true;

		const response = await formsApi.updatePermissions(this.s.selectedForm.id, [
			{
				subject_type: 'role',
				subject_id: 'member',
				policy: {
					actions: this.s.memberPermissionDraft,
					record_scope: this.s.memberRecordScopeDraft,
					fields: this.memberFieldPolicy()
				}
			},
			...this.adminRevealPolicies()
		]);

		this.s.permissionsSaving = false;

		if (response.code !== 0 || !response.data) {
			toast.error(
				response.error_code === 'owner_field_required'
					? translate('forms.commerce.ownerRequired')
					: describeResult(response)
			);

			return;
		}

		this.s.formPermissions = response.data;
		this.s.memberPermissionDraft = rolePermissionActions(response.data, 'member');
		this.s.memberRecordScopeDraft = roleRecordScope(response.data, 'member');
		this.s.memberFieldReadDraft = this.roleFieldReadPermissions(response.data, 'member');
		this.s.memberFieldWriteDraft = this.roleFieldWritePermissions(response.data, 'member');
		this.s.fieldRevealDraft = this.revealDrafts(response.data);
		toast.success(translate('forms.permissionsSaved'));
	};

	defaultFieldWriteDraft = (): Record<string, boolean> => {
		return Object.fromEntries(this.s.fields.map((field) => [field.key, true]));
	};

	defaultFieldReadDraft = (): Record<string, boolean> => {
		return Object.fromEntries(this.s.fields.map((field) => [field.key, true]));
	};

	roleFieldReadPermissions = (
		permissions: FormPermissions,
		role: 'owner' | 'admin' | 'member'
	): Record<string, boolean> => {
		const row = permissions.policies.find(
			(policy) => policy.subject_type === 'role' && policy.subject_id === role
		);
		const fieldPolicies = row?.policy?.fields ?? {};

		return Object.fromEntries(
			this.s.fields.map((field) => [field.key, fieldPolicies[field.key]?.read ?? true])
		);
	};

	roleFieldWritePermissions = (
		permissions: FormPermissions,
		role: 'owner' | 'admin' | 'member'
	): Record<string, boolean> => {
		const row = permissions.policies.find(
			(policy) => policy.subject_type === 'role' && policy.subject_id === role
		);
		const fieldPolicies = row?.policy?.fields ?? {};

		return Object.fromEntries(
			this.s.fields.map((field) => [field.key, fieldPolicies[field.key]?.write ?? true])
		);
	};

	memberFieldPolicy = (): Record<string, FieldPolicy> => {
		const policy: Record<string, FieldPolicy> = {};

		for (const field of this.s.fields) {
			const fieldPolicy: FieldPolicy = {};

			if (this.s.memberFieldReadDraft[field.key] === false) fieldPolicy.read = false;
			if (this.s.memberFieldWriteDraft[field.key] === false) fieldPolicy.write = false;
			if (this.revealGranted('member', field)) fieldPolicy.reveal = true;
			if (Object.keys(fieldPolicy).length > 0) policy[field.key] = fieldPolicy;
		}

		return policy;
	};

	setMemberPermission = (action: FormPermissionAction, enabled: boolean) => {
		this.s.memberPermissionDraft = { ...this.s.memberPermissionDraft, [action]: enabled };
	};

	setMemberRecordScope = (scope: FormRecordScope) => {
		this.s.memberRecordScopeDraft = scope;
	};

	setMemberFieldRead = (fieldKey: string, enabled: boolean) => {
		this.s.memberFieldReadDraft = { ...this.s.memberFieldReadDraft, [fieldKey]: enabled };

		if (!enabled) {
			this.s.memberFieldWriteDraft = { ...this.s.memberFieldWriteDraft, [fieldKey]: false };
		}
	};

	setMemberFieldWrite = (fieldKey: string, enabled: boolean) => {
		this.s.memberFieldWriteDraft = { ...this.s.memberFieldWriteDraft, [fieldKey]: enabled };

		if (enabled) {
			this.s.memberFieldReadDraft = { ...this.s.memberFieldReadDraft, [fieldKey]: true };
		}
	};

	/** Reveal grants of every role, read from the stored policies (default: not granted). */
	revealDrafts = (
		permissions: FormPermissions
	): Record<SecretRevealRole, Record<string, boolean>> => {
		const drafts: Record<SecretRevealRole, Record<string, boolean>> = {
			owner: {},
			admin: {},
			member: {}
		};

		for (const role of SECRET_REVEAL_ROLES) {
			const row = permissions.policies.find(
				(policy) => policy.subject_type === 'role' && policy.subject_id === role
			);
			const fieldPolicies = row?.policy?.fields ?? {};

			for (const field of this.s.fields.filter(isSecretField)) {
				if (fieldPolicies[field.key]?.reveal === true) drafts[role][field.key] = true;
			}
		}

		return drafts;
	};

	revealGranted = (role: SecretRevealRole, field: FormField): boolean => {
		return isSecretField(field) && this.s.fieldRevealDraft[role][field.key] === true;
	};

	setReveal = (role: SecretRevealRole, fieldKey: string, granted: boolean) => {
		this.s.fieldRevealDraft = {
			...this.s.fieldRevealDraft,
			[role]: { ...this.s.fieldRevealDraft[role], [fieldKey]: granted }
		};
	};

	/**
	 * Policy rows for the roles that bypass the read and write policies: only their reveal grants
	 * are written, merged into the stored row so nothing else of it changes, and only when this
	 * form has secret fields and the viewer may set grants.
	 */
	adminRevealPolicies = (): UpsertFormPermissionPolicy[] => {
		if (!this.s.canEditReveal || this.s.secretFields.length === 0) return [];

		const rows: UpsertFormPermissionPolicy[] = [];

		for (const role of ['owner', 'admin'] as const) {
			const stored = this.s.formPermissions?.policies.find(
				(policy) => policy.subject_type === 'role' && policy.subject_id === role
			);
			const fields: Record<string, FieldPolicy> = { ...(stored?.policy?.fields ?? {}) };
			let changed = false;

			for (const field of this.s.secretFields) {
				const wanted = this.revealGranted(role, field);
				const before = fields[field.key]?.reveal === true;

				if (wanted === before) continue;

				changed = true;

				const entry: FieldPolicy = { ...(fields[field.key] ?? {}) };

				if (wanted) entry.reveal = true;
				else delete entry.reveal;

				if (Object.keys(entry).length > 0) fields[field.key] = entry;
				else delete fields[field.key];
			}

			if (changed) {
				rows.push({
					subject_type: 'role',
					subject_id: role,
					policy: { ...(stored?.policy ?? {}), fields }
				});
			}
		}

		return rows;
	};

	memberFieldHidden = (field: FormField): boolean => {
		return this.s.memberFieldReadDraft[field.key] === false;
	};

	memberFieldLocked = (field: FormField): boolean => {
		return this.s.memberFieldWriteDraft[field.key] === false;
	};
}
