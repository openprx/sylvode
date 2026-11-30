<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import { onDestroy } from 'svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import { rows, type Config } from '#lib/forms/commerce.js';
	import { galleryLimit, galleryUrl, uploadGalleryImage } from '#lib/forms/image-gallery.js';
	let {
		project,
		value,
		disabled,
		onchange,
		onbusy
	}: {
		project: string;
		value: unknown;
		disabled: boolean;
		onchange: (v: Config[]) => void;
		onbusy: (v: boolean) => void;
	} = $props();
	const images = $derived(rows(value));
	let busy = $state(false);
	let message = $state('');
	let active = true;
	onDestroy(() => {
		active = false;
		if (busy) onbusy(false);
	});
	async function add(e: Event) {
		const input = e.currentTarget as HTMLInputElement;
		const files = Array.from(input.files ?? []);
		input.value = '';
		message = '';
		if (files.length + images.length > galleryLimit) {
			message = $t('forms.commerce.galleryLimit');
			return;
		}
		busy = true;
		onbusy(true);
		const next = [...images];
		try {
			for (const file of files) {
				const item = await uploadGalleryImage(project, file);
				if (!active) return;
				next.push(item);
				onchange([...next]);
			}
		} catch (error) {
			message = error instanceof Error ? error.message : $t('toast.uploadFail');
		} finally {
			if (active) {
				busy = false;
				onbusy(false);
			}
		}
	}
</script>

<ul class="grid grid-cols-2 gap-2 sm:grid-cols-3">
	{#each images as item, i (i)}
		<li class="min-w-0">
			{#if galleryUrl(item)}<img
					src={galleryUrl(item)}
					alt={String(item.name ?? '')}
					class="h-20 w-full rounded-control object-cover"
				/>{/if}
			<span class="block truncate text-meta">{String(item.name ?? '')}</span>
			<Button
				size="sm"
				variant="secondary"
				disabled={disabled || busy}
				onclick={() => onchange(images.filter((_, index) => index !== i))}
				>{$t('forms.attachmentRemove')}</Button
			>
		</li>
	{/each}
</ul>
<label class="block text-support"
	>{$t('forms.commerce.addImages')}
	<input
		type="file"
		class="block w-full text-support"
		multiple
		accept="image/png,image/jpeg,image/gif,image/webp"
		disabled={disabled || busy || images.length >= galleryLimit}
		onchange={add}
	/>
</label>
{#if busy}<p role="status">{$t('forms.commerce.uploading')}</p>{/if}
{#if message}<p role="alert" class="text-danger">{message}</p>{/if}
