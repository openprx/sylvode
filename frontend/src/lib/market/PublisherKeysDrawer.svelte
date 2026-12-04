<svelte:options runes />

<script lang="ts">
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import KeyRound from '@lucide/svelte/icons/key-round';
	import Plus from '@lucide/svelte/icons/plus';
	import ShieldOff from '@lucide/svelte/icons/shield-off';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import { confirmAction } from '#lib/ui/dialog/confirm.js';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { marketApi, type PublisherKey } from './api';
	import { fingerprint, shortDate, type Role } from './index-logic';
	import { validatePublisherKeyInput } from './scenario-meta';

	let {
		open = $bindable(false),
		workspaceId,
		role,
		onchanged
	}: {
		open?: boolean;
		workspaceId: string;
		role: Role;
		onchanged?: () => void;
	} = $props();

	let loading = $state(false);
	let loadError = $state<string | null>(null);
	let keys = $state.raw<PublisherKey[]>([]);

	let showAddForm = $state(false);
	let publisher = $state('');
	let publicKey = $state('');
	let formError = $state<string | null>(null);
	let submitting = $state(false);
	let revokingId = $state<string | null>(null);

	const lang = $derived($locale ?? 'zh');
	const isOwner = $derived(role === 'owner');
	const activeKeys = $derived(keys.filter((k) => k.status === 'active'));
	const revokedKeys = $derived(keys.filter((k) => k.status !== 'active'));

	$effect(() => {
		if (open) {
			void loadKeys();
		} else {
			showAddForm = false;
			formError = null;
		}
	});

	async function loadKeys() {
		loading = true;
		loadError = null;
		const res = await marketApi.listPublisherKeys(workspaceId);
		loading = false;
		if (res.code !== 0 || !res.data) {
			loadError = describeResult(res, get(t)('market.keys.loadFailed'));
			keys = [];
			return;
		}
		keys = res.data.items;
	}

	async function registerKey() {
		const err = validatePublisherKeyInput(publisher, publicKey);
		if (err) {
			formError = get(t)(`market.keys.validation.${err}`);
			return;
		}
		formError = null;
		submitting = true;
		const res = await marketApi.registerPublisherKey(workspaceId, {
			publisher: publisher.trim(),
			public_key: publicKey.trim()
		});
		submitting = false;
		if (res.code !== 0 || !res.data) {
			formError = describeResult(res, get(t)('market.keys.registerFailed'));
			return;
		}
		toast.success(
			get(t)('market.keys.registeredToast', { values: { publisher: res.data.publisher } })
		);
		publisher = '';
		publicKey = '';
		showAddForm = false;
		await loadKeys();
		onchanged?.();
	}

	async function revokeKey(key: PublisherKey) {
		const fp = fingerprint(key.key_id);
		const confirmed = await confirmAction({
			tone: 'destructive',
			title: get(t)('market.keys.revokeTitle', { values: { publisher: key.publisher } }),
			body: get(t)('market.keys.revokeBody', {
				values: { publisher: key.publisher, keyId: `${fp.algorithm} ${fp.groups}` }
			}),
			confirmLabel: get(t)('market.keys.revokeConfirm')
		});
		if (!confirmed) return;

		revokingId = key.id;
		const res = await marketApi.revokePublisherKey(workspaceId, key.id);
		revokingId = null;
		if (res.code !== 0) {
			toast.error(describeResult(res, get(t)('market.keys.revokeFailed')));
			return;
		}
		toast.success(get(t)('market.keys.revokedToast', { values: { publisher: key.publisher } }));
		await loadKeys();
		onchanged?.();
	}
</script>

<Modal
	bind:open
	title={$t('market.keys.title')}
	maxWidthClass="max-w-2xl"
	onclose={() => (open = false)}
>
	<div class="space-y-4" data-market-publisher-keys>
		<p class="text-support text-fg-muted">{$t('market.keys.lead')}</p>

		{#if !isOwner}
			<TipBar tone="neutral">{$t('market.keys.ownerOnlyNote')}</TipBar>
		{:else if !showAddForm}
			<div class="flex justify-end">
				<Button
					variant="primary"
					size="sm"
					onclick={() => {
						formError = null;
						showAddForm = true;
					}}
					data-market-add-key-btn
				>
					<span class="btn-inline">
						<Plus size={14} aria-hidden="true" />
						{$t('market.keys.registerButton')}
					</span>
				</Button>
			</div>
		{:else}
			<form
				class="space-y-3 rounded-card border border-line bg-surface p-4"
				onsubmit={(event) => {
					event.preventDefault();
					void registerKey();
				}}
				data-market-add-key-form
			>
				<div class="text-label font-semibold text-fg">{$t('market.keys.registerTitle')}</div>
				<TextField
					label={$t('market.keys.publisherLabel')}
					helper={$t('market.keys.publisherHelper')}
					placeholder={$t('market.keys.publisherPlaceholder')}
					bind:value={publisher}
					spellcheck={false}
					autocomplete="off"
					disabled={submitting}
				/>
				<TextField
					label={$t('market.keys.publicKeyLabel')}
					helper={$t('market.keys.publicKeyHelper')}
					placeholder={$t('market.keys.publicKeyPlaceholder')}
					bind:value={publicKey}
					spellcheck={false}
					autocomplete="off"
					disabled={submitting}
				/>
				{#if formError}
					<TipBar tone="danger">{formError}</TipBar>
				{/if}
				<div class="flex justify-end gap-2">
					<Button
						variant="text"
						size="sm"
						disabled={submitting}
						onclick={() => {
							showAddForm = false;
							formError = null;
						}}
					>
						{$t('common.cancel')}
					</Button>
					<Button variant="primary" size="sm" type="submit" disabled={submitting}>
						{submitting ? $t('market.keys.registering') : $t('market.keys.registerSubmit')}
					</Button>
				</div>
			</form>
		{/if}

		{#if loading}
			<div class="rounded-card border border-line bg-surface p-4 text-support text-fg-muted">
				{$t('market.loading')}
			</div>
		{:else if loadError}
			<TipBar tone="danger" action={{ label: $t('market.retry'), run: () => void loadKeys() }}>
				{loadError}
			</TipBar>
		{:else if keys.length === 0}
			<div
				class="rounded-card border border-line bg-surface p-6 text-center text-support text-fg-muted"
			>
				<KeyRound size={20} class="mx-auto mb-2 text-fg-muted" aria-hidden="true" />
				<div>{$t('market.keys.empty')}</div>
			</div>
		{:else}
			{#if activeKeys.length > 0}
				<section class="space-y-2">
					<h3 class="text-meta font-medium text-fg-muted">
						{$t('market.keys.activeSection', { values: { count: activeKeys.length } })}
					</h3>
					<ul class="space-y-2">
						{#each activeKeys as key (key.id)}
							{@const fp = fingerprint(key.key_id)}
							<li
								class="flex flex-wrap items-start justify-between gap-3 rounded-card border border-line bg-raised p-3"
								data-market-key-row={key.key_id}
							>
								<div class="min-w-0 flex-1 space-y-1">
									<div class="flex flex-wrap items-center gap-2">
										<span class="text-support font-semibold text-fg">{key.publisher}</span>
										<StatusChip tone="success">{$t('market.keys.statusActive')}</StatusChip>
									</div>
									<div class="mono text-meta text-fg-muted">
										{fp.algorithm ? `${fp.algorithm}: ` : ''}{fp.groups}
									</div>
									<div class="text-meta text-fg-muted">
										{$t('market.keys.createdAt', {
											values: { when: shortDate(key.created_at, lang) }
										})}
									</div>
								</div>
								{#if isOwner}
									<Button
										variant="text"
										size="sm"
										disabled={revokingId === key.id}
										onclick={() => void revokeKey(key)}
										data-market-revoke-key={key.id}
									>
										<span class="btn-inline text-danger">
											<ShieldOff size={14} aria-hidden="true" />
											{$t('market.keys.revokeButton')}
										</span>
									</Button>
								{/if}
							</li>
						{/each}
					</ul>
				</section>
			{/if}

			{#if revokedKeys.length > 0}
				<section class="space-y-2">
					<h3 class="text-meta font-medium text-fg-muted">
						{$t('market.keys.revokedSection', { values: { count: revokedKeys.length } })}
					</h3>
					<ul class="space-y-2">
						{#each revokedKeys as key (key.id)}
							{@const fp = fingerprint(key.key_id)}
							<li
								class="rounded-card border border-line bg-surface p-3 opacity-80"
								data-market-key-row={key.key_id}
							>
								<div class="flex flex-wrap items-center gap-2">
									<span class="text-support font-medium text-fg">{key.publisher}</span>
									<StatusChip tone="danger">{$t('market.keys.statusRevoked')}</StatusChip>
								</div>
								<div class="mono mt-1 text-meta text-fg-muted">
									{fp.algorithm ? `${fp.algorithm}: ` : ''}{fp.groups}
								</div>
								{#if key.revoked_at}
									<div class="mt-1 text-meta text-fg-muted">
										{$t('market.keys.revokedAt', {
											values: { when: shortDate(key.revoked_at, lang) }
										})}
									</div>
								{/if}
							</li>
						{/each}
					</ul>
				</section>
			{/if}
		{/if}
	</div>

	{#snippet footer()}
		<Button variant="secondary" onclick={() => (open = false)}>{$t('common.close')}</Button>
	{/snippet}
</Modal>

<style>
	.btn-inline {
		display: inline-flex;
		align-items: center;
		gap: var(--rf-space-2);
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
		overflow-wrap: anywhere;
	}
</style>
