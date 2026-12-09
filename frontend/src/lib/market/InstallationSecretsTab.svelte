<svelte:options runes />

<script lang="ts">
	import { tick, untrack } from 'svelte';
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import KeyRound from '@lucide/svelte/icons/key-round';
	import Lock from '@lucide/svelte/icons/lock';
	import RefreshCw from '@lucide/svelte/icons/refresh-cw';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import {
		buildMaskedSecretRows,
		deleteInstallationSecret,
		listInstallationSecrets,
		putInstallationSecret,
		validateSecretKey,
		type SecretMetadata
	} from '#lib/api/extensions-external.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { shortDate } from './index-logic';

	interface Props {
		workspaceId: string;
		installationId: string;
		declaredSecretKeys?: string[];
	}

	let { workspaceId, installationId, declaredSecretKeys = [] }: Props = $props();

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let secrets = $state.raw<SecretMetadata[]>([]);

	let secretKeyInput = $state('');
	let secretValueInput = $state('');
	let keyError = $state('');
	let valueError = $state('');
	let saving = $state(false);
	let deletingKey = $state<string | null>(null);
	let secretFormEl: HTMLFormElement | undefined = $state();
	let loadToken = 0;

	const lang = $derived($locale ?? 'zh');
	const rows = $derived(buildMaskedSecretRows(secrets, declaredSecretKeys));

	async function loadSecrets(ws: string, instId: string) {
		const token = ++loadToken;
		loading = true;
		loadError = null;
		const res = await listInstallationSecrets(ws, instId);
		if (token !== loadToken) return;
		loading = false;
		if (res.code !== 0 || !res.data) {
			loadError = describeResult(res);
			return;
		}
		secrets = res.data.secrets ?? [];
	}

	async function selectKeyForRotate(key: string) {
		secretKeyInput = key;
		secretValueInput = '';
		keyError = '';
		valueError = '';
		await tick();
		secretFormEl?.scrollIntoView({ behavior: 'smooth', block: 'nearest' });
		secretFormEl?.querySelector<HTMLInputElement>('input[type="password"]')?.focus();
	}

	async function handleSaveSecret() {
		if (saving) return;
		const normalizedKey = secretKeyInput.trim();
		if (!validateSecretKey(normalizedKey)) {
			keyError = $t('market.external.secrets.invalidKey');
			return;
		}
		if (secretValueInput.length === 0) {
			valueError = $t('market.external.secrets.valueRequired');
			return;
		}
		keyError = '';
		valueError = '';

		saving = true;
		const res = await putInstallationSecret(workspaceId, installationId, {
			secret_key: normalizedKey,
			value: secretValueInput
		});
		saving = false;

		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}

		// Wipe clear-text input from component state immediately after encryption succeeds.
		secretValueInput = '';
		secretKeyInput = '';
		const saved = res.data;
		secrets = [...secrets.filter((s) => s.secret_key !== saved.secret_key), saved].sort((a, b) =>
			a.secret_key.localeCompare(b.secret_key)
		);
		toast.success($t('market.external.secrets.savedToast', { values: { key: saved.secret_key } }));
	}

	async function handleDeleteSecret(secretKey: string) {
		if (deletingKey) return;
		const confirmed = await confirmAction({
			tone: 'destructive',
			title: get(t)('market.external.secrets.deleteTitle', { values: { key: secretKey } }),
			body: get(t)('market.external.secrets.deleteBody'),
			confirmLabel: get(t)('market.external.secrets.deleteConfirm')
		});
		if (!confirmed) return;

		deletingKey = secretKey;
		const res = await deleteInstallationSecret(workspaceId, installationId, secretKey);
		deletingKey = null;
		if (res.code !== 0) {
			toast.error(describeResult(res));
			return;
		}
		secrets = secrets.filter((item) => item.secret_key !== secretKey);
		toast.success($t('market.external.secrets.deletedToast', { values: { key: secretKey } }));
	}

	$effect(() => {
		const ws = workspaceId;
		const instId = installationId;
		untrack(() => {
			void loadSecrets(ws, instId);
		});
		return () => {
			loadToken += 1;
		};
	});
</script>

<div class="space-y-4 pt-2" data-testid="installation-secrets-tab">
	<TipBar tone="neutral">
		{$t('market.external.secrets.securityNotice')}
	</TipBar>

	<form
		bind:this={secretFormEl}
		class="space-y-3 rounded-card border border-line bg-surface p-4"
		onsubmit={(e) => {
			e.preventDefault();
			void handleSaveSecret();
		}}
	>
		<div class="flex items-center gap-2 text-label font-medium text-fg">
			<KeyRound size={15} aria-hidden="true" />
			<span>{$t('market.external.secrets.formTitle')}</span>
		</div>

		<div class="secret-form-grid">
			<TextField
				label={$t('market.external.secrets.keyLabel')}
				placeholder={$t('market.external.secrets.keyPlaceholder')}
				helper={$t('market.external.secrets.keyHelper')}
				error={keyError || undefined}
				bind:value={secretKeyInput}
				autocomplete="off"
				oninput={() => (keyError = '')}
			/>
			<TextField
				type="password"
				label={$t('market.external.secrets.valueLabel')}
				placeholder={$t('market.external.secrets.valuePlaceholder')}
				helper={$t('market.external.secrets.valueHelper')}
				error={valueError || undefined}
				bind:value={secretValueInput}
				autocomplete="new-password"
				oninput={() => (valueError = '')}
			/>
		</div>

		<div class="flex justify-end">
			<Button
				variant="primary"
				size="sm"
				type="submit"
				loading={saving}
				disabled={!secretKeyInput.trim() || secretValueInput.length === 0}
				data-testid="installation-secret-save-btn"
			>
				<Lock size={14} aria-hidden="true" />
				{$t('market.external.secrets.saveAction')}
			</Button>
		</div>
	</form>

	<section class="space-y-2">
		<h3 class="text-label font-medium text-fg">
			{$t('market.external.secrets.listTitle', { values: { count: rows.length } })}
		</h3>

		{#if loading}
			<p class="text-support text-fg-muted">{$t('market.loading')}</p>
		{:else if loadError}
			<StateBlock
				kind="loadFailed"
				message={loadError}
				action={{ run: () => void loadSecrets(workspaceId, installationId) }}
			/>
		{:else if rows.length === 0}
			<p
				class="rounded-card border border-dashed border-line bg-surface p-4 text-support text-fg-muted"
			>
				{$t('market.external.secrets.empty')}
			</p>
		{:else}
			<ul class="space-y-2">
				{#each rows as row (row.secret_key)}
					<li
						class="flex flex-wrap items-center justify-between gap-3 rounded-card border border-line bg-surface p-3"
						data-secret-key={row.secret_key}
					>
						<div class="min-w-0 space-y-1">
							<div class="flex flex-wrap items-center gap-2">
								<code class="mono text-support font-semibold text-fg">{row.secret_key}</code>
								{#if row.configured}
									<StatusChip tone="success">
										{$t('market.external.secrets.encryptedBadge')}
									</StatusChip>
								{:else}
									<StatusChip tone="warning">
										{$t('market.external.secrets.notConfiguredBadge')}
									</StatusChip>
								{/if}
								{#if row.key_id}
									<StatusChip tone="neutral">
										{$t('market.external.secrets.keyIdBadge', { values: { id: row.key_id } })}
									</StatusChip>
								{/if}
							</div>
							<div class="text-meta text-fg-muted">
								{#if row.updated_at}
									{$t('market.external.secrets.updatedAt', {
										values: { when: shortDate(row.updated_at, lang) }
									})}
								{:else}
									{$t('market.external.secrets.declaredHint')}
								{/if}
							</div>
						</div>

						<div class="flex items-center gap-2">
							<Button
								variant="secondary"
								size="sm"
								onclick={() => void selectKeyForRotate(row.secret_key)}
							>
								<RefreshCw size={13} aria-hidden="true" />
								{row.configured
									? $t('market.external.secrets.rotateAction')
									: $t('market.external.secrets.setAction')}
							</Button>
							{#if row.configured}
								<Button
									variant="danger-quiet"
									size="sm"
									loading={deletingKey === row.secret_key}
									onclick={() => void handleDeleteSecret(row.secret_key)}
								>
									<Trash2 size={13} aria-hidden="true" />
									{$t('market.external.secrets.deleteAction')}
								</Button>
							{/if}
						</div>
					</li>
				{/each}
			</ul>
		{/if}
	</section>
</div>

<style>
	.secret-form-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr));
		gap: var(--rf-space-4);
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
</style>
