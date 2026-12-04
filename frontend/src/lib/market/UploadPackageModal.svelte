<svelte:options runes />

<script lang="ts">
	import { get } from 'svelte/store';
	import { locale, t } from 'svelte-i18n';
	import Upload from '@lucide/svelte/icons/upload';
	import PackageCheck from '@lucide/svelte/icons/package-check';
	import KeyRound from '@lucide/svelte/icons/key-round';
	import FileArchive from '@lucide/svelte/icons/file-archive';
	import { describeResult } from '#lib/i18n/describe.js';
	import { toast } from '#lib/stores/toast.js';
	import Modal from '#lib/components/Modal.svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import ProgressBar from '#lib/ui/progress-bar/ProgressBar.svelte';
	import StatusChip from '#lib/ui/status-chip/StatusChip.svelte';
	import TipBar from '#lib/ui/tip-bar/TipBar.svelte';
	import { marketApi, type PackageSummary } from './api';
	import { formatSize } from './index-logic';
	import { pickText } from './logic';
	import { friendlyPackageTitle, validateUploadFile } from './scenario-meta';

	let {
		open = $bindable(false),
		workspaceId,
		onuploaded,
		oninstall,
		onopenkeys
	}: {
		open?: boolean;
		workspaceId: string;
		onuploaded?: (pkg: PackageSummary) => void;
		oninstall?: (digest: string) => void;
		onopenkeys?: () => void;
	} = $props();

	let dragging = $state(false);
	let selectedFile = $state<File | null>(null);
	let validationError = $state<string | null>(null);
	let uploading = $state(false);
	let progressPercent = $state(0);
	let uploaded = $state<PackageSummary | null>(null);
	let uploadError = $state<string | null>(null);
	let keyProblem = $state<'key_unknown' | 'key_revoked' | null>(null);
	let fileInput = $state<HTMLInputElement | null>(null);
	let abortController: AbortController | null = null;

	const lang = $derived($locale ?? 'zh');

	function reset() {
		abortController?.abort();
		abortController = null;
		dragging = false;
		selectedFile = null;
		validationError = null;
		uploading = false;
		progressPercent = 0;
		uploaded = null;
		uploadError = null;
		keyProblem = null;
		if (fileInput) fileInput.value = '';
	}

	function handleClose() {
		reset();
		open = false;
	}

	function pickFile(file: File | null) {
		uploaded = null;
		uploadError = null;
		keyProblem = null;
		if (!file) {
			selectedFile = null;
			validationError = null;
			return;
		}
		const err = validateUploadFile(file);
		if (err) {
			selectedFile = null;
			validationError = get(t)(`market.upload.validation.${err}`);
			return;
		}
		selectedFile = file;
		validationError = null;
	}

	function onInputChange(event: Event) {
		const target = event.currentTarget as HTMLInputElement;
		pickFile(target.files?.[0] ?? null);
	}

	function onDragOver(event: DragEvent) {
		event.preventDefault();
		if (!uploading) dragging = true;
	}

	function onDragLeave() {
		dragging = false;
	}

	function onDrop(event: DragEvent) {
		event.preventDefault();
		dragging = false;
		if (uploading) return;
		const file = event.dataTransfer?.files?.[0] ?? null;
		pickFile(file);
	}

	function extractKeyProblem(
		errorCode: string | undefined,
		details: unknown
	): 'key_unknown' | 'key_revoked' | null {
		if (errorCode !== 'package_invalid' || typeof details !== 'object' || details === null) {
			return null;
		}
		const record = details as Record<string, unknown>;
		if (record.reason !== 'signature_invalid') return null;
		if (record.cause === 'key_unknown') return 'key_unknown';
		if (record.cause === 'key_revoked') return 'key_revoked';
		return null;
	}

	function describeUploadFailure(
		errorCode: string | undefined,
		details: unknown,
		fallback: string
	): string {
		if (errorCode === 'package_version_exists') {
			return get(t)('market.upload.errorVersionExists');
		}
		if (errorCode === 'package_quota_exceeded') {
			return get(t)('market.upload.errorQuotaExceeded');
		}
		if (errorCode === 'package_storage_exceeded') {
			return get(t)('market.upload.errorStorageExceeded');
		}
		if (errorCode === 'package_invalid' && typeof details === 'object' && details !== null) {
			const record = details as Record<string, unknown>;
			if (record.cause === 'key_unknown') return get(t)('market.upload.errorKeyUnknown');
			if (record.cause === 'key_revoked') return get(t)('market.upload.errorKeyRevoked');
			if (record.reason === 'too_large') return get(t)('market.upload.validation.too_large');
			if (typeof record.message === 'string' && record.message.trim()) {
				return record.message;
			}
		}
		return fallback;
	}

	async function startUpload() {
		if (!selectedFile || uploading) return;
		uploading = true;
		progressPercent = 0;
		uploadError = null;
		keyProblem = null;
		abortController = new AbortController();

		const result = await marketApi.uploadPackage(
			workspaceId,
			selectedFile,
			({ loaded, total }) => {
				if (total && total > 0) {
					progressPercent = Math.min(99, Math.round((loaded / total) * 100));
				} else {
					progressPercent = 50;
				}
			},
			abortController.signal
		);

		uploading = false;
		abortController = null;

		if (result.code !== 0 || !result.data) {
			keyProblem = extractKeyProblem(result.error_code, result.details);
			uploadError = describeUploadFailure(
				result.error_code,
				result.details,
				describeResult(result, get(t)('market.upload.failed'))
			);
			return;
		}

		progressPercent = 100;
		uploaded = result.data;
		toast.success(
			get(t)('market.upload.successToast', {
				values: { name: friendlyPackageTitle(result.data, lang), version: result.data.version }
			})
		);
		onuploaded?.(result.data);
	}

	function installNow() {
		if (!uploaded) return;
		const digest = uploaded.digest;
		handleClose();
		oninstall?.(digest);
	}

	function openKeyManager() {
		handleClose();
		onopenkeys?.();
	}

	function kindLabel(value: string): string {
		const key = `market.kindOne.${value}`;
		const text = get(t)(key);
		return text === key ? value : text;
	}
</script>

<Modal bind:open title={$t('market.upload.title')} maxWidthClass="max-w-xl" onclose={handleClose}>
	<div class="space-y-4" data-market-upload-modal>
		{#if uploaded}
			<div class="rounded-card border border-line bg-surface p-4" data-market-upload-success>
				<div class="flex items-start gap-3">
					<span class="mt-0.5 text-success">
						<PackageCheck size={20} aria-hidden="true" />
					</span>
					<div class="min-w-0 flex-1 space-y-1">
						<div class="text-label font-semibold text-fg">
							{friendlyPackageTitle(uploaded, lang)}
						</div>
						<div class="text-meta text-fg-muted">
							<span class="mono">{uploaded.package_key}</span>
							· {$t('market.version', { values: { version: uploaded.version } })}
						</div>
						{#if pickText(uploaded.summary, lang)}
							<p class="pt-1 text-support text-fg-muted">
								{pickText(uploaded.summary, lang)}
							</p>
						{/if}
						<div class="flex flex-wrap items-center gap-2 pt-2">
							<StatusChip>{kindLabel(uploaded.kind)}</StatusChip>
							{#if uploaded.publisher}
								<StatusChip
									>{$t('market.publisher', { values: { name: uploaded.publisher.id } })}</StatusChip
								>
							{/if}
							{#if uploaded.custom_code}
								<StatusChip tone="warning">{$t('market.customCode')}</StatusChip>
							{/if}
						</div>
					</div>
				</div>
			</div>
			<TipBar tone="success">{$t('market.upload.readyToInstallNote')}</TipBar>
		{:else}
			<p class="text-support text-fg-muted">{$t('market.upload.lead')}</p>

			<!-- svelte-ignore a11y_no_static_element_interactions -->
			<div
				class="dropzone"
				class:dragging
				class:disabled={uploading}
				ondragover={onDragOver}
				ondragleave={onDragLeave}
				ondrop={onDrop}
				data-market-upload-dropzone
			>
				<input
					bind:this={fileInput}
					type="file"
					accept=".svpkg"
					class="sr-only"
					disabled={uploading}
					onchange={onInputChange}
				/>
				<Upload size={24} class="dropzone-icon" aria-hidden="true" />
				<div class="text-label font-medium text-fg">
					{selectedFile ? selectedFile.name : $t('market.upload.dropPrompt')}
				</div>
				<div class="text-meta text-fg-muted">
					{#if selectedFile}
						<span class="inline-flex items-center gap-1">
							<FileArchive size={14} aria-hidden="true" />
							{formatSize(selectedFile.size, lang)}
						</span>
					{:else}
						{$t('market.upload.constraints')}
					{/if}
				</div>
				<div class="pt-1">
					<Button
						variant="secondary"
						size="sm"
						disabled={uploading}
						onclick={() => fileInput?.click()}
					>
						{selectedFile ? $t('market.upload.changeFile') : $t('market.upload.chooseFile')}
					</Button>
				</div>
			</div>

			{#if validationError}
				<TipBar tone="danger" data-market-upload-validation-error>{validationError}</TipBar>
			{/if}

			{#if uploading}
				<ProgressBar
					value={progressPercent}
					label={$t('market.upload.uploading')}
					message={$t('market.upload.verifyingNote')}
				/>
			{/if}

			{#if uploadError}
				<TipBar tone="danger" data-market-upload-error>{uploadError}</TipBar>
			{/if}

			{#if keyProblem}
				<div
					class="flex flex-wrap items-center justify-between gap-3 rounded-card border border-warning bg-surface p-3"
					data-market-upload-key-callout
				>
					<div class="flex min-w-0 flex-1 items-start gap-2 text-support text-fg">
						<KeyRound size={16} class="mt-0.5 shrink-0 text-warning" aria-hidden="true" />
						<span>
							{keyProblem === 'key_unknown'
								? $t('market.upload.keyUnknownHelp')
								: $t('market.upload.keyRevokedHelp')}
						</span>
					</div>
					{#if onopenkeys}
						<Button
							variant="secondary"
							size="sm"
							onclick={openKeyManager}
							data-market-open-keys-cta
						>
							{$t('market.keys.manageButton')}
						</Button>
					{/if}
				</div>
			{/if}
		{/if}
	</div>

	{#snippet footer()}
		{#if uploaded}
			<Button variant="text" onclick={handleClose}>{$t('common.close')}</Button>
			{#if oninstall}
				<Button variant="primary" onclick={installNow} data-market-upload-install-now>
					{$t('market.upload.installNow')}
				</Button>
			{/if}
		{:else}
			<Button variant="text" onclick={handleClose}>{$t('common.cancel')}</Button>
			<Button
				variant="primary"
				disabled={!selectedFile || uploading}
				onclick={() => void startUpload()}
				data-market-upload-submit
			>
				{uploading ? $t('market.upload.uploading') : $t('market.upload.submit')}
			</Button>
		{/if}
	{/snippet}
</Modal>

<style>
	.dropzone {
		display: flex;
		flex-direction: column;
		align-items: center;
		justify-content: center;
		gap: var(--rf-space-3);
		padding: var(--rf-space-8) var(--rf-space-6);
		border: 1.5px dashed var(--rf-line-strong);
		border-radius: var(--rf-radius-card);
		background: var(--rf-surface);
		text-align: center;
		transition:
			border-color var(--rf-duration-fast) var(--rf-ease-standard),
			background-color var(--rf-duration-fast) var(--rf-ease-standard);
	}
	.dropzone.dragging {
		border-color: var(--rf-primary);
		background: var(--rf-selected);
	}
	.dropzone.disabled {
		opacity: 0.7;
	}
	.dropzone :global(.dropzone-icon) {
		color: var(--rf-secondary);
	}
	.mono {
		font-family: var(--rf-font-mono-stack, ui-monospace, monospace);
	}
</style>
