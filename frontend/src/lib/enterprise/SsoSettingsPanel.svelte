<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import KeyRound from '@lucide/svelte/icons/key-round';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Plus from '@lucide/svelte/icons/plus';
	import ShieldAlert from '@lucide/svelte/icons/shield-alert';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import UserX from '@lucide/svelte/icons/user-x';
	import {
		createSsoProvider,
		deleteSsoProvider,
		deprovisionSsoUser,
		listSsoProviders,
		updateSsoProvider,
		type CreateSsoProviderInput,
		type SsoProtocol,
		type SsoProvider
	} from '#lib/api/enterprise.js';
	import { workspacesApi, type WorkspaceMember } from '#lib/api/workspaces.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import DestructiveDialog from '#lib/ui/dialog/DestructiveDialog.svelte';
	import Dialog from '#lib/ui/dialog/Dialog.svelte';
	import Segmented from '#lib/ui/segmented/Segmented.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import Switch from '#lib/ui/switch/Switch.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import Textarea from '#lib/ui/textarea/Textarea.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { parseAllowedDomains, validateHttpsSsoUrl, validateSsoSlug } from './global.js';

	interface Props {
		workspaceId: string;
	}

	let { workspaceId }: Props = $props();

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let providers = $state<SsoProvider[]>([]);
	let members = $state<WorkspaceMember[]>([]);

	// Add/Edit modal state
	let modalOpen = $state(false);
	let editingProvider = $state<SsoProvider | null>(null);
	let saving = $state(false);
	let modalError = $state<string | null>(null);
	let togglingId = $state<string | null>(null);

	let protocol = $state<SsoProtocol>('oidc');
	let displayName = $state('');
	let slug = $state('');
	let issuerUrl = $state('');
	let clientId = $state('');
	let jwksUri = $state('');
	let authEndpoint = $state('');
	let tokenEndpoint = $state('');
	let samlEntityId = $state('');
	let samlSsoUrl = $state('');
	let samlCertPem = $state('');
	let allowedDomainsText = $state('');
	let enabled = $state(true);
	let enforceSso = $state(false);

	// Delete confirmation dialog state
	let deleteTarget = $state<SsoProvider | null>(null);
	let deleting = $state(false);

	// Instant Deprovision state
	let selectedMemberId = $state('');
	let deprovisionDialogOpen = $state(false);
	let deprovisioning = $state(false);

	const selectedMember = $derived(
		members.find((member) => member.user_id === selectedMemberId) ?? null
	);

	const protocolOptions = $derived([
		{ value: 'oidc' as const, label: $t('enterprise.sso.protocolOidc') },
		{ value: 'saml' as const, label: $t('enterprise.sso.protocolSaml') }
	]);

	async function loadProviders(): Promise<void> {
		loading = true;
		loadError = null;
		const [ssoRes, membersRes] = await Promise.all([
			listSsoProviders(workspaceId),
			workspacesApi.getMembers(workspaceId).catch(() => null)
		]);
		loading = false;
		if (ssoRes.code !== 0 || !ssoRes.data) {
			loadError = describeResult(ssoRes);
			return;
		}
		providers = ssoRes.data.items ?? [];
		if (membersRes && membersRes.code === 0 && membersRes.data) {
			members = membersRes.data.items ?? [];
		}
	}

	function openCreateModal(): void {
		editingProvider = null;
		protocol = 'oidc';
		displayName = '';
		slug = '';
		issuerUrl = '';
		clientId = '';
		jwksUri = '';
		authEndpoint = '';
		tokenEndpoint = '';
		samlEntityId = '';
		samlSsoUrl = '';
		samlCertPem = '';
		allowedDomainsText = '';
		enabled = true;
		enforceSso = false;
		modalError = null;
		modalOpen = true;
	}

	function openEditModal(provider: SsoProvider): void {
		editingProvider = provider;
		protocol = provider.protocol;
		displayName = provider.display_name;
		slug = provider.slug;
		issuerUrl = provider.issuer_url;
		clientId = provider.client_id ?? '';
		jwksUri = provider.jwks_uri ?? '';
		authEndpoint = provider.authorization_endpoint ?? '';
		tokenEndpoint = provider.token_endpoint ?? '';
		samlEntityId = provider.saml_idp_entity_id ?? '';
		samlSsoUrl = provider.saml_sso_url ?? '';
		samlCertPem = provider.saml_idp_cert_pem ?? '';
		allowedDomainsText = (provider.allowed_domains ?? []).join(', ');
		enabled = provider.enabled;
		enforceSso = provider.enforce_sso;
		modalError = null;
		modalOpen = true;
	}

	function closeModal(): void {
		if (saving) return;
		modalOpen = false;
		modalError = null;
	}

	function validateModal(): CreateSsoProviderInput | null {
		if (!displayName.trim()) {
			modalError = $t('enterprise.sso.validationNameRequired');
			return null;
		}
		if (!validateSsoSlug(slug)) {
			modalError = $t('enterprise.sso.validationSlugInvalid');
			return null;
		}
		const issuerCheck = validateHttpsSsoUrl(issuerUrl);
		if (!issuerCheck.ok) {
			modalError = $t('enterprise.sso.validationHttpsRequired', {
				values: { field: $t('enterprise.sso.issuerUrlLabel') }
			});
			return null;
		}

		const domains = parseAllowedDomains(allowedDomainsText);

		if (protocol === 'oidc') {
			if (!clientId.trim()) {
				modalError = $t('enterprise.sso.validationOidcClientRequired');
				return null;
			}
			const optionalHttpsChecks: Array<{ value: string; label: string }> = [
				{ value: jwksUri, label: $t('enterprise.sso.jwksUriLabel') },
				{ value: authEndpoint, label: $t('enterprise.sso.authEndpointLabel') },
				{ value: tokenEndpoint, label: $t('enterprise.sso.tokenEndpointLabel') }
			];
			for (const item of optionalHttpsChecks) {
				if (item.value.trim() && !validateHttpsSsoUrl(item.value).ok) {
					modalError = $t('enterprise.sso.validationHttpsRequired', {
						values: { field: item.label }
					});
					return null;
				}
			}
			return {
				protocol: 'oidc',
				slug: slug.trim(),
				display_name: displayName.trim(),
				enabled,
				enforce_sso: enforceSso,
				issuer_url: issuerCheck.url,
				client_id: clientId.trim(),
				jwks_uri: jwksUri.trim() || null,
				authorization_endpoint: authEndpoint.trim() || null,
				token_endpoint: tokenEndpoint.trim() || null,
				allowed_domains: domains
			};
		}

		const ssoUrlCheck = validateHttpsSsoUrl(samlSsoUrl);
		if (!ssoUrlCheck.ok) {
			modalError = $t('enterprise.sso.validationHttpsRequired', {
				values: { field: $t('enterprise.sso.samlSsoUrlLabel') }
			});
			return null;
		}
		if (!samlCertPem.trim().includes('BEGIN CERTIFICATE')) {
			modalError = $t('enterprise.sso.validationSamlCertRequired');
			return null;
		}

		return {
			protocol: 'saml',
			slug: slug.trim(),
			display_name: displayName.trim(),
			enabled,
			enforce_sso: enforceSso,
			issuer_url: issuerCheck.url,
			saml_idp_entity_id: samlEntityId.trim() || issuerCheck.url,
			saml_sso_url: ssoUrlCheck.url,
			saml_idp_cert_pem: samlCertPem.trim(),
			allowed_domains: domains
		};
	}

	async function handleSaveProvider(): Promise<void> {
		if (saving) return;
		modalError = null;
		const payload = validateModal();
		if (!payload) return;

		saving = true;
		const res = editingProvider
			? await updateSsoProvider(workspaceId, editingProvider.id, payload)
			: await createSsoProvider(workspaceId, payload);
		saving = false;

		if (res.code !== 0 || !res.data) {
			modalError = describeResult(res);
			return;
		}
		const saved = res.data;
		if (editingProvider) {
			providers = providers.map((item) => (item.id === saved.id ? saved : item));
			toast.success($t('enterprise.sso.updatedToast', { values: { name: saved.display_name } }));
		} else {
			providers = [saved, ...providers];
			toast.success($t('enterprise.sso.createdToast', { values: { name: saved.display_name } }));
		}
		modalOpen = false;
	}

	async function handleQuickToggle(provider: SsoProvider): Promise<void> {
		if (togglingId) return;
		togglingId = provider.id;
		const res = await updateSsoProvider(workspaceId, provider.id, {
			enabled: !provider.enabled
		});
		togglingId = null;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		const saved = res.data;
		providers = providers.map((item) => (item.id === saved.id ? saved : item));
	}

	async function confirmDeleteProvider(): Promise<void> {
		if (!deleteTarget || deleting) return;
		deleting = true;
		const target = deleteTarget;
		const res = await deleteSsoProvider(workspaceId, target.id);
		deleting = false;
		if (res.code !== 0) {
			toast.error(describeResult(res));
			return;
		}
		providers = providers.filter((item) => item.id !== target.id);
		deleteTarget = null;
		toast.success($t('enterprise.sso.deletedToast', { values: { name: target.display_name } }));
	}

	async function confirmDeprovisionMember(): Promise<void> {
		if (!selectedMember || deprovisioning) return;
		deprovisioning = true;
		const res = await deprovisionSsoUser(workspaceId, selectedMember.user_id);
		deprovisioning = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}
		deprovisionDialogOpen = false;
		members = members.filter((member) => member.user_id !== selectedMember.user_id);
		selectedMemberId = '';
		toast.success(
			$t('enterprise.sso.deprovisionSuccess', {
				values: {
					sessions: res.data.sessions_revoked,
					grants: res.data.oauth_grants_revoked
				}
			})
		);
	}

	function memberDisplayName(member: WorkspaceMember): string {
		if (member.name && member.email) return `${member.name} (${member.email})`;
		return member.name || member.email || member.user_id;
	}

	$effect(() => {
		void workspaceId;
		void loadProviders();
	});
</script>

<section class="enterprise-card" data-testid="sso-settings-panel">
	<header class="card-head">
		<div class="head-row">
			<div class="head-title">
				<KeyRound size={18} aria-hidden="true" />
				<h2>{$t('enterprise.sso.title')}</h2>
			</div>
			<Button
				variant="primary"
				size="sm"
				onclick={openCreateModal}
				data-testid="sso-add-provider-btn"
			>
				<Plus size={14} aria-hidden="true" />
				{$t('enterprise.sso.addProvider')}
			</Button>
		</div>
		<p class="card-desc">{$t('enterprise.sso.subtitle')}</p>
	</header>

	{#if loading}
		<StateBlock kind="loading" thing={$t('enterprise.sso.thing')} />
	{:else if loadError}
		<StateBlock
			kind="loadFailed"
			thing={$t('enterprise.sso.thing')}
			message={loadError}
			action={{ run: () => void loadProviders() }}
		/>
	{:else}
		{#if providers.length === 0}
			<div class="empty-box">{$t('enterprise.sso.empty')}</div>
		{:else}
			<div class="provider-list">
				{#each providers as provider (provider.id)}
					<article class="provider-row" data-testid={`sso-provider-${provider.slug}`}>
						<div class="provider-info">
							<div class="provider-title-row">
								<h3>{provider.display_name}</h3>
								<StatusChip tone="neutral">{provider.protocol.toUpperCase()}</StatusChip>
								<StatusChip tone={provider.enabled ? 'success' : 'warning'}>
									{provider.enabled
										? $t('enterprise.sso.statusEnabled')
										: $t('enterprise.sso.statusDisabled')}
								</StatusChip>
								{#if provider.enforce_sso}
									<StatusChip tone="danger">{$t('enterprise.sso.badgeEnforced')}</StatusChip>
								{/if}
							</div>
							<div class="provider-meta">
								<code class="mono-tag">{provider.slug}</code>
								<span class="issuer-url">{provider.issuer_url}</span>
							</div>
							<div class="provider-domains">
								<span>{$t('enterprise.sso.domainsPrefix')}</span>
								<span>
									{provider.allowed_domains.length > 0
										? provider.allowed_domains.join(', ')
										: $t('enterprise.sso.domainsAny')}
								</span>
							</div>
						</div>

						<div class="provider-actions">
							<Switch
								checked={provider.enabled}
								disabled={togglingId === provider.id}
								aria-label={provider.display_name}
								onchange={() => void handleQuickToggle(provider)}
							/>
							<Button variant="secondary" size="sm" onclick={() => openEditModal(provider)}>
								<Pencil size={14} aria-hidden="true" />
								{$t('enterprise.sso.editAction')}
							</Button>
							<Button variant="danger-quiet" size="sm" onclick={() => (deleteTarget = provider)}>
								<Trash2 size={14} aria-hidden="true" />
								{$t('enterprise.sso.deleteAction')}
							</Button>
						</div>
					</article>
				{/each}
			</div>
		{/if}

		<hr class="divider" />

		<div class="deprovision-block">
			<div class="head-title">
				<ShieldAlert size={16} aria-hidden="true" />
				<h3>{$t('enterprise.sso.deprovisionTitle')}</h3>
			</div>

			<TipBar tone="warning">{$t('enterprise.sso.deprovisionNotice')}</TipBar>

			{#if members.length > 0}
				<div class="deprovision-controls">
					<div class="field-block">
						<label class="field-label" for="sso-deprovision-member">
							{$t('enterprise.sso.deprovisionMemberLabel')}
						</label>
						<select
							id="sso-deprovision-member"
							class="select-control"
							bind:value={selectedMemberId}
						>
							<option value="">{$t('enterprise.sso.deprovisionPlaceholder')}</option>
							{#each members as member (member.user_id)}
								<option value={member.user_id}>{memberDisplayName(member)}</option>
							{/each}
						</select>
					</div>
					<Button
						variant="danger-quiet"
						size="sm"
						disabled={!selectedMember}
						onclick={() => (deprovisionDialogOpen = true)}
						data-testid="sso-deprovision-btn"
					>
						<UserX size={14} aria-hidden="true" />
						{$t('enterprise.sso.deprovisionAction')}
					</Button>
				</div>
			{/if}
		</div>
	{/if}
</section>

<Dialog
	open={modalOpen}
	title={editingProvider ? $t('enterprise.sso.editProvider') : $t('enterprise.sso.addProvider')}
	size="wide"
	error={modalError}
	onclose={closeModal}
	testId="sso-provider-dialog"
>
	<div class="modal-form">
		<div class="field-block">
			<span class="field-label">{$t('enterprise.sso.protocolLabel')}</span>
			<Segmented
				options={protocolOptions}
				bind:value={protocol}
				label={$t('enterprise.sso.protocolLabel')}
				width="fill"
			/>
		</div>

		<div class="two-col">
			<TextField
				label={$t('enterprise.sso.displayNameLabel')}
				placeholder={$t('enterprise.sso.displayNamePlaceholder')}
				bind:value={displayName}
				required
			/>
			<TextField
				label={$t('enterprise.sso.slugLabel')}
				placeholder={$t('enterprise.sso.slugPlaceholder')}
				helper={$t('enterprise.sso.slugHelper')}
				bind:value={slug}
				required
			/>
		</div>

		<TextField
			label={$t('enterprise.sso.issuerUrlLabel')}
			placeholder={$t('enterprise.sso.issuerUrlPlaceholder')}
			bind:value={issuerUrl}
			type="url"
			required
		/>

		{#if protocol === 'oidc'}
			<div class="two-col">
				<TextField
					label={$t('enterprise.sso.clientIdLabel')}
					placeholder={$t('enterprise.sso.clientIdPlaceholder')}
					bind:value={clientId}
					required
				/>
				<TextField
					label={$t('enterprise.sso.jwksUriLabel')}
					placeholder={$t('enterprise.sso.jwksUriPlaceholder')}
					bind:value={jwksUri}
					type="url"
				/>
			</div>
			<div class="two-col">
				<TextField
					label={$t('enterprise.sso.authEndpointLabel')}
					placeholder={$t('enterprise.sso.authEndpointPlaceholder')}
					bind:value={authEndpoint}
					type="url"
				/>
				<TextField
					label={$t('enterprise.sso.tokenEndpointLabel')}
					placeholder={$t('enterprise.sso.tokenEndpointPlaceholder')}
					bind:value={tokenEndpoint}
					type="url"
				/>
			</div>
		{:else}
			<div class="two-col">
				<TextField
					label={$t('enterprise.sso.samlEntityIdLabel')}
					placeholder={$t('enterprise.sso.samlEntityIdPlaceholder')}
					bind:value={samlEntityId}
				/>
				<TextField
					label={$t('enterprise.sso.samlSsoUrlLabel')}
					placeholder={$t('enterprise.sso.samlSsoUrlPlaceholder')}
					bind:value={samlSsoUrl}
					type="url"
					required
				/>
			</div>
			<Textarea
				label={$t('enterprise.sso.samlCertPemLabel')}
				placeholder={$t('enterprise.sso.samlCertPemPlaceholder')}
				bind:value={samlCertPem}
				rows={5}
				required
			/>
		{/if}

		<TextField
			label={$t('enterprise.sso.allowedDomainsLabel')}
			placeholder={$t('enterprise.sso.allowedDomainsPlaceholder')}
			helper={$t('enterprise.sso.allowedDomainsHelper')}
			bind:value={allowedDomainsText}
		/>

		<div class="switch-stack">
			<Switch bind:checked={enabled} label={$t('enterprise.sso.enabledLabel')} />
			<Switch bind:checked={enforceSso} label={$t('enterprise.sso.enforceSsoLabel')} />
		</div>
	</div>

	{#snippet actions()}
		<Button variant="secondary" onclick={closeModal} disabled={saving}>
			{$t('enterprise.sso.cancel')}
		</Button>
		<Button variant="primary" loading={saving} onclick={() => void handleSaveProvider()}>
			{$t('enterprise.sso.saveProvider')}
		</Button>
	{/snippet}
</Dialog>

{#if deleteTarget}
	<DestructiveDialog
		open={Boolean(deleteTarget)}
		title={$t('enterprise.sso.deleteTitle', { values: { name: deleteTarget.display_name } })}
		confirmLabel={$t('enterprise.sso.deleteConfirm')}
		busy={deleting}
		onconfirm={confirmDeleteProvider}
		onclose={() => {
			if (!deleting) deleteTarget = null;
		}}
		testId="sso-delete-dialog"
	>
		<p class="dialog-copy">{$t('enterprise.sso.deleteBody')}</p>
	</DestructiveDialog>
{/if}

{#if selectedMember}
	<DestructiveDialog
		open={deprovisionDialogOpen}
		title={$t('enterprise.sso.deprovisionDialogTitle', {
			values: { name: memberDisplayName(selectedMember) }
		})}
		confirmLabel={$t('enterprise.sso.deprovisionDialogConfirm')}
		busy={deprovisioning}
		onconfirm={confirmDeprovisionMember}
		onclose={() => {
			if (!deprovisioning) deprovisionDialogOpen = false;
		}}
		testId="sso-deprovision-dialog"
	>
		<p class="dialog-copy">
			{$t('enterprise.sso.deprovisionDialogBody', {
				values: { name: memberDisplayName(selectedMember) }
			})}
		</p>
	</DestructiveDialog>
{/if}

<style>
	.enterprise-card {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-5);
		padding: var(--rf-space-6);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface-white);
	}
	.card-head {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.head-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-3);
	}
	.head-title {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
		color: var(--rf-text);
	}
	h2 {
		margin: 0;
		font-size: var(--rf-size-subhead);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	h3 {
		margin: 0;
		font-size: var(--rf-size-body);
		font-weight: var(--rf-weight-semibold);
		color: var(--rf-text);
	}
	.card-desc {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.empty-box {
		padding: var(--rf-space-5);
		border: var(--rf-border-width) dashed var(--rf-line-strong);
		border-radius: var(--rf-radius-card);
		text-align: center;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.provider-list {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
	}
	.provider-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		justify-content: space-between;
		gap: var(--rf-space-4);
		padding: var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-card);
		background: var(--rf-bg);
	}
	.provider-info {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
		min-width: 0;
	}
	.provider-title-row {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.provider-meta {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-2);
		font-size: var(--rf-size-meta);
		color: var(--rf-secondary);
	}
	.mono-tag {
		padding: 2px var(--rf-space-2);
		border: var(--rf-border-width) solid var(--rf-line);
		border-radius: var(--rf-radius-xs);
		background: var(--rf-surface-white);
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
		color: var(--rf-text);
	}
	.issuer-url {
		word-break: break-all;
	}
	.provider-domains {
		display: flex;
		flex-wrap: wrap;
		gap: var(--rf-space-1);
		font-size: var(--rf-size-meta);
		color: var(--rf-secondary);
	}
	.provider-actions {
		display: flex;
		flex-wrap: wrap;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.divider {
		border: 0;
		border-top: var(--rf-border-width) solid var(--rf-line);
		margin: 0;
	}
	.deprovision-block {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
	}
	.deprovision-controls {
		display: grid;
		grid-template-columns: minmax(14rem, 1fr) auto;
		gap: var(--rf-space-3);
		align-items: end;
	}
	@media (max-width: 640px) {
		.deprovision-controls {
			grid-template-columns: 1fr;
		}
	}
	.field-block {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-2);
	}
	.field-label {
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
	.select-control {
		width: 100%;
		height: var(--rf-field-height);
		padding-inline: var(--rf-space-4);
		border: var(--rf-border-width) solid var(--rf-input-border);
		border-radius: var(--rf-radius-input);
		background: var(--rf-input);
		color: var(--rf-text);
		font: inherit;
		font-size: var(--rf-size-body);
	}
	.modal-form {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-4);
	}
	.two-col {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr));
		gap: var(--rf-space-3);
	}
	.switch-stack {
		display: flex;
		flex-direction: column;
		gap: var(--rf-space-3);
	}
	.dialog-copy {
		margin: 0;
		color: var(--rf-secondary);
		font-size: var(--rf-size-secondary);
	}
</style>
