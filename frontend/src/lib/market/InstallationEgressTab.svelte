<svelte:options runes />

<script lang="ts">
	import { untrack } from 'svelte';
	import { locale, t } from 'svelte-i18n';
	import Globe from '@lucide/svelte/icons/globe';
	import Plus from '@lucide/svelte/icons/plus';
	import ShieldBan from '@lucide/svelte/icons/shield-ban';
	import {
		ALLOWED_EGRESS_METHODS,
		grantInstallationEgress,
		listInstallationEgress,
		parseEgressPathPrefixes,
		revokeInstallationEgress,
		validateEgressHost,
		type AllowedEgressMethod,
		type EgressGrant
	} from '#lib/api/extensions-external.js';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import StateBlock from '#lib/ui/state-block/StateBlock.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import Switch from '#lib/ui/switch/Switch.svelte';
	import TextField from '#lib/ui/text-field/TextField.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { shortDate } from './index-logic';

	interface Props {
		workspaceId: string;
		installationId: string;
	}

	let { workspaceId, installationId }: Props = $props();

	let loading = $state(true);
	let loadError = $state<string | null>(null);
	let grants = $state.raw<EgressGrant[]>([]);
	let includeRevoked = $state(false);

	let hostInput = $state('');
	let selectedMethods = $state<AllowedEgressMethod[]>(['GET', 'POST']);
	let prefixesInput = $state('/');
	let hostError = $state('');
	let prefixError = $state('');
	let granting = $state(false);
	let revokingHost = $state<string | null>(null);
	let loadToken = 0;

	const lang = $derived($locale ?? 'zh');

	const hostValidation = $derived(hostInput.trim() ? validateEgressHost(hostInput) : null);
	const inlineHostError = $derived.by(() => {
		if (hostError) return hostError;
		if (!hostValidation || hostValidation.ok) return undefined;
		return $t(`market.external.egress.validation.${hostValidation.reason}`);
	});

	function toggleMethod(method: AllowedEgressMethod) {
		if (selectedMethods.includes(method)) {
			if (selectedMethods.length <= 1) return;
			selectedMethods = selectedMethods.filter((m) => m !== method);
		} else {
			selectedMethods = [...selectedMethods, method];
		}
	}

	async function loadGrants(
		ws = workspaceId,
		instId = installationId,
		withRevoked = includeRevoked
	) {
		const token = ++loadToken;
		loading = true;
		loadError = null;
		const res = await listInstallationEgress(ws, instId, {
			include_revoked: withRevoked
		});
		if (token !== loadToken) return;
		loading = false;
		if (res.code !== 0 || !res.data) {
			loadError = describeResult(res);
			return;
		}
		grants = res.data.grants ?? [];
	}

	async function handleGrant() {
		if (granting) return;
		const validated = validateEgressHost(hostInput);
		if (!validated.ok) {
			hostError = $t(`market.external.egress.validation.${validated.reason}`);
			return;
		}
		const parsedPrefixes = parseEgressPathPrefixes(prefixesInput);
		if (!parsedPrefixes.ok) {
			prefixError = $t('market.external.egress.validation.invalid_prefix', {
				values: { prefix: parsedPrefixes.invalidPrefix }
			});
			return;
		}
		hostError = '';
		prefixError = '';

		granting = true;
		const res = await grantInstallationEgress(workspaceId, installationId, {
			host: validated.host,
			allowed_methods: [...selectedMethods],
			path_prefixes: parsedPrefixes.prefixes
		});
		granting = false;
		if (res.code !== 0 || !res.data) {
			toast.error(describeResult(res));
			return;
		}

		hostInput = '';
		prefixesInput = '/';
		toast.success($t('market.external.egress.grantedToast', { values: { host: res.data.host } }));
		await loadGrants();
	}

	async function handleRevoke(host: string) {
		if (revokingHost) return;
		revokingHost = host;
		const res = await revokeInstallationEgress(workspaceId, installationId, host);
		revokingHost = null;
		if (res.code !== 0) {
			toast.error(describeResult(res));
			return;
		}
		toast.success($t('market.external.egress.revokedToast', { values: { host } }));
		await loadGrants();
	}

	$effect(() => {
		const ws = workspaceId;
		const instId = installationId;
		const withRevoked = includeRevoked;
		untrack(() => {
			void loadGrants(ws, instId, withRevoked);
		});
		return () => {
			loadToken += 1;
		};
	});
</script>

<div class="space-y-4 pt-2" data-testid="installation-egress-tab">
	<TipBar tone="neutral">
		{$t('market.external.egress.policyNotice')}
	</TipBar>

	<form
		class="space-y-3 rounded-card border border-line bg-surface p-4"
		onsubmit={(e) => {
			e.preventDefault();
			void handleGrant();
		}}
	>
		<div class="flex items-center gap-2 text-label font-medium text-fg">
			<Globe size={15} aria-hidden="true" />
			<span>{$t('market.external.egress.addTitle')}</span>
		</div>

		<div class="egress-grid">
			<TextField
				label={$t('market.external.egress.hostLabel')}
				placeholder={$t('market.external.egress.hostPlaceholder')}
				helper={$t('market.external.egress.hostHelper')}
				error={inlineHostError}
				bind:value={hostInput}
				autocomplete="off"
				oninput={() => (hostError = '')}
			/>
			<TextField
				label={$t('market.external.egress.prefixesLabel')}
				placeholder="/v1/charges, /v1/payment_intents"
				helper={$t('market.external.egress.prefixesHelper')}
				error={prefixError || undefined}
				bind:value={prefixesInput}
				autocomplete="off"
				oninput={() => (prefixError = '')}
			/>
		</div>

		<div class="space-y-1.5">
			<span class="text-meta text-fg-muted">{$t('market.external.egress.methodsLabel')}</span>
			<div
				class="flex flex-wrap gap-1.5"
				role="group"
				aria-label={$t('market.external.egress.methodsLabel')}
			>
				{#each ALLOWED_EGRESS_METHODS as method (method)}
					{@const active = selectedMethods.includes(method)}
					<button
						type="button"
						aria-pressed={active}
						onclick={() => toggleMethod(method)}
						class="mono rounded-control border px-2.5 py-1 text-caption font-medium motion-safe:transition-colors {active
							? 'border-primary bg-primary text-on-primary'
							: 'border-line bg-raised text-fg-muted hover:border-line-strong hover:text-fg'}"
					>
						{method}
					</button>
				{/each}
			</div>
		</div>

		<div class="flex justify-end">
			<Button
				variant="primary"
				size="sm"
				type="submit"
				loading={granting}
				disabled={!hostValidation?.ok}
				data-testid="installation-egress-approve-btn"
			>
				<Plus size={14} aria-hidden="true" />
				{$t('market.external.egress.approveAction')}
			</Button>
		</div>
	</form>

	<section class="space-y-2.5">
		<div class="flex flex-wrap items-center justify-between gap-2">
			<h3 class="text-label font-medium text-fg">
				{$t('market.external.egress.listTitle', { values: { count: grants.length } })}
			</h3>
			<Switch bind:checked={includeRevoked} label={$t('market.external.egress.showRevoked')} />
		</div>

		{#if loading}
			<p class="text-support text-fg-muted">{$t('market.loading')}</p>
		{:else if loadError}
			<StateBlock kind="loadFailed" message={loadError} action={{ run: () => void loadGrants() }} />
		{:else if grants.length === 0}
			<p
				class="rounded-card border border-dashed border-line bg-surface p-4 text-support text-fg-muted"
			>
				{$t('market.external.egress.empty')}
			</p>
		{:else}
			<ul class="space-y-2">
				{#each grants as grant (grant.id)}
					{@const revoked = Boolean(grant.revoked_at)}
					<li
						class="flex flex-wrap items-start justify-between gap-3 rounded-card border border-line bg-surface p-3"
						data-egress-host={grant.host}
					>
						<div class="min-w-0 space-y-1.5">
							<div class="flex flex-wrap items-center gap-2">
								<code class="mono text-support font-semibold text-fg">https://{grant.host}</code>
								<StatusChip tone={revoked ? 'neutral' : 'success'}>
									{revoked
										? $t('market.external.egress.statusRevoked')
										: $t('market.external.egress.statusActive')}
								</StatusChip>
							</div>
							<div class="flex flex-wrap items-center gap-1.5">
								{#each grant.allowed_methods as method (method)}
									<span
										class="mono rounded-control border border-line bg-raised px-1.5 py-0.5 text-caption text-fg"
									>
										{method}
									</span>
								{/each}
								{#each grant.path_prefixes as prefix (prefix)}
									<span
										class="mono rounded-control bg-raised px-1.5 py-0.5 text-caption text-fg-muted"
									>
										{prefix}
									</span>
								{/each}
							</div>
							<div class="text-meta text-fg-muted">
								{$t('market.external.egress.approvedAt', {
									values: { when: shortDate(grant.approved_at, lang) }
								})}
								{#if grant.revoked_at}
									· {$t('market.external.egress.revokedAt', {
										values: { when: shortDate(grant.revoked_at, lang) }
									})}
								{/if}
							</div>
						</div>

						{#if !revoked}
							<Button
								variant="danger-quiet"
								size="sm"
								loading={revokingHost === grant.host}
								onclick={() => void handleRevoke(grant.host)}
							>
								<ShieldBan size={13} aria-hidden="true" />
								{$t('market.external.egress.revokeAction')}
							</Button>
						{/if}
					</li>
				{/each}
			</ul>
		{/if}
	</section>
</div>

<style>
	.egress-grid {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr));
		gap: var(--rf-space-4);
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
</style>
