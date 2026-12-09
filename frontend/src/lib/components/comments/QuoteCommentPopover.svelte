<script lang="ts">
	import { tick } from 'svelte';
	import { get } from 'svelte/store';
	import { t } from 'svelte-i18n';
	import ArrowDownToLine from '@lucide/svelte/icons/arrow-down-to-line';
	import AtSign from '@lucide/svelte/icons/at-sign';
	import Check from '@lucide/svelte/icons/check';
	import Copy from '@lucide/svelte/icons/copy';
	import MessageSquareQuote from '@lucide/svelte/icons/message-square-quote';
	import X from '@lucide/svelte/icons/x';
	import type { WorkspaceMember } from '#lib/api/members.js';
	import BotIcon from '#lib/components/BotIcon.svelte';
	import Textarea from '#lib/components/Textarea.svelte';
	import { nameOrSomeone } from '#lib/people/display.js';
	import {
		insertMentionText,
		mentionTrigger,
		pickedIds,
		withPicked,
		type PickedMention
	} from '#lib/people/mentions.js';
	import { toast } from '#lib/stores/toast.js';
	import Button from '#lib/ui/button/Button.svelte';
	import { isAllowedUploadMime } from '#lib/utils/upload.js';
	import {
		clampPopoverPosition,
		composeQuotedComment,
		formatQuotedBlock
	} from './quote-comment.js';

	export interface QuoteCommentTarget {
		quote: string;
		authorLabel?: string | null;
		authorMember?: WorkspaceMember | null;
		sourceKind: 'comment' | 'description';
		anchorX: number;
		anchorY: number;
	}

	interface Props {
		target: QuoteCommentTarget | null;
		members: readonly WorkspaceMember[];
		currentUserId: string;
		submitting?: boolean;
		onclose: () => void;
		onsubmit: (payload: { content: string; mentions: string[] }) => Promise<boolean>;
		ontransfer: (payload: { content: string; picked: PickedMention[] }) => void;
		onpasteimage?: (file: File) => Promise<string | null>;
	}

	let {
		target,
		members,
		currentUserId,
		submitting = false,
		onclose,
		onsubmit,
		ontransfer,
		onpasteimage
	}: Props = $props();

	let mode = $state<'menu' | 'composer'>('menu');
	let body = $state('');
	let picked = $state<PickedMention[]>([]);
	let mentionAuthor = $state(false);
	let showMentionDropdown = $state(false);
	let mentionFilter = $state('');
	let mentionAnchorIndex = $state<number | null>(null);
	let textareaEl = $state<HTMLTextAreaElement | null>(null);
	let containerEl = $state<HTMLDivElement | null>(null);
	let uploadingPaste = $state(false);

	let viewportWidth = $state(typeof window !== 'undefined' ? window.innerWidth : 1280);
	let viewportHeight = $state(typeof window !== 'undefined' ? window.innerHeight : 800);

	$effect(() => {
		if (!target) return;
		mode = 'menu';
		body = '';
		picked = [];
		mentionAuthor = false;
		showMentionDropdown = false;
		mentionFilter = '';
		mentionAnchorIndex = null;
		if (typeof window !== 'undefined') {
			viewportWidth = window.innerWidth;
			viewportHeight = window.innerHeight;
		}
	});

	$effect(() => {
		if (!target || typeof window === 'undefined') return;

		const handleResize = () => {
			viewportWidth = window.innerWidth;
			viewportHeight = window.innerHeight;
		};

		const handleMouseDown = (event: MouseEvent) => {
			const node = event.target as Node | null;
			if (containerEl && node && containerEl.contains(node)) {
				return;
			}
			// Keep the composer open if the user has already typed a draft so an accidental click outside doesn't drop text.
			if (mode === 'composer' && body.trim().length > 0) {
				return;
			}
			onclose();
		};

		const handleKeyDown = (event: KeyboardEvent) => {
			if (event.key !== 'Escape') return;
			event.preventDefault();
			if (mode === 'composer' && showMentionDropdown) {
				showMentionDropdown = false;
				return;
			}
			onclose();
		};

		const handleScroll = () => {
			if (mode === 'menu') {
				onclose();
			}
		};

		window.addEventListener('resize', handleResize);
		window.addEventListener('mousedown', handleMouseDown, true);
		window.addEventListener('keydown', handleKeyDown, true);
		window.addEventListener('scroll', handleScroll, true);

		return () => {
			window.removeEventListener('resize', handleResize);
			window.removeEventListener('mousedown', handleMouseDown, true);
			window.removeEventListener('keydown', handleKeyDown, true);
			window.removeEventListener('scroll', handleScroll, true);
		};
	});

	function isBotMember(member: WorkspaceMember): boolean {
		return member.entity_type === 'bot';
	}

	const selectableMembers = $derived(members.filter((member) => member.user_id !== currentUserId));

	const MAX_MENTION_SUGGESTIONS = 8;

	const filteredMembers = $derived.by(() => {
		if (!showMentionDropdown) return [];
		const q = mentionFilter.trim().toLowerCase();
		if (!q) return selectableMembers.slice(0, MAX_MENTION_SUGGESTIONS);
		return selectableMembers
			.filter((member) => {
				const name = (member.name ?? '').toLowerCase();
				const email = (member.email ?? '').toLowerCase();
				return name.includes(q) || email.includes(q);
			})
			.slice(0, MAX_MENTION_SUGGESTIONS);
	});

	const canMentionAuthor = $derived(
		Boolean(target?.authorMember && target.authorMember.user_id !== currentUserId)
	);

	const authorDisplayName = $derived.by(() => {
		if (!target) return '';
		if (target.authorMember) {
			return nameOrSomeone(target.authorMember.name, $t);
		}
		return target.authorLabel?.trim() ?? '';
	});

	const composerWidth = $derived(Math.min(440, Math.max(280, viewportWidth - 24)));

	const menuPos = $derived.by(() => {
		if (!target) return { left: 0, top: 0 };
		return clampPopoverPosition({
			anchorX: target.anchorX,
			anchorY: target.anchorY,
			width: 184,
			height: 88,
			viewportWidth,
			viewportHeight
		});
	});

	const composerPos = $derived.by(() => {
		if (!target) return { left: 0, top: 0 };
		return clampPopoverPosition({
			anchorX: target.anchorX,
			anchorY: target.anchorY,
			width: composerWidth,
			height: 360,
			viewportWidth,
			viewportHeight
		});
	});

	async function openComposer() {
		mode = 'composer';
		await tick();
		textareaEl?.focus();
	}

	async function copySelection() {
		if (!target) return;
		try {
			await navigator.clipboard.writeText(target.quote);
			toast.success(get(t)('issue.quoteComment.copiedSelection'));
		} catch {
			toast.error(get(t)('issue.quoteComment.copyFailed'));
		}
		if (mode === 'menu') {
			onclose();
		}
	}

	function handleInput(event: Event) {
		const textarea = event.target as HTMLTextAreaElement;
		textareaEl = textarea;
		const trigger = mentionTrigger(textarea.value, textarea.selectionStart ?? 0);
		mentionAnchorIndex = trigger.start;
		mentionFilter = trigger.filter;
		showMentionDropdown = trigger.start !== null;
	}

	async function selectMention(member: WorkspaceMember) {
		if (!textareaEl) return;
		const displayName = nameOrSomeone(member.name, get(t));
		const cursorPos = textareaEl.selectionStart ?? body.length;
		const inserted = insertMentionText(body, mentionAnchorIndex, cursorPos, displayName);
		body = inserted.text;
		picked = withPicked(picked, { id: member.user_id, text: displayName });
		await tick();
		textareaEl.focus();
		textareaEl.setSelectionRange(inserted.cursor, inserted.cursor);
		showMentionDropdown = false;
		mentionFilter = '';
		mentionAnchorIndex = null;
	}

	async function handlePaste(event: ClipboardEvent) {
		if (!onpasteimage) return;
		const items = event.clipboardData?.items;
		if (!items) return;
		for (const item of items) {
			if (item.kind === 'file' && isAllowedUploadMime(item.type)) {
				event.preventDefault();
				const file = item.getAsFile();
				if (!file) return;
				uploadingPaste = true;
				try {
					const markdown = await onpasteimage(file);
					if (markdown) {
						const suffix = body.endsWith('\n') || !body ? '' : '\n';
						body = `${body}${suffix}${markdown}\n`;
					}
				} finally {
					uploadingPaste = false;
				}
				return;
			}
		}
	}

	function activeAuthorMentionName(): string | null {
		if (!mentionAuthor || !canMentionAuthor || !target?.authorMember) {
			return null;
		}
		return nameOrSomeone(target.authorMember.name, get(t));
	}

	function collectMentionIds(finalBody: string): string[] {
		const ids = pickedIds(finalBody, picked);
		if (mentionAuthor && canMentionAuthor && target?.authorMember) {
			const authorId = target.authorMember.user_id;
			if (!ids.includes(authorId)) {
				return [...ids, authorId];
			}
		}
		return ids;
	}

	async function handleSubmit() {
		if (!target || submitting || uploadingPaste || !body.trim()) return;
		const mentionAuthorName = activeAuthorMentionName();
		const content = composeQuotedComment({
			quote: target.quote,
			authorLabel: authorDisplayName || null,
			body,
			mentionAuthorName
		});
		const mentions = collectMentionIds(content);
		const ok = await onsubmit({ content, mentions });
		if (ok) {
			body = '';
			picked = [];
			mentionAuthor = false;
			onclose();
		}
	}

	function handleTransferToBottom() {
		if (!target) return;
		const mentionAuthorName = activeAuthorMentionName();
		let content: string;
		if (body.trim()) {
			content = composeQuotedComment({
				quote: target.quote,
				authorLabel: authorDisplayName || null,
				body,
				mentionAuthorName
			});
		} else {
			const quoteBlock = formatQuotedBlock(target.quote, authorDisplayName || null);
			const prefix = mentionAuthorName ? `@${mentionAuthorName} ` : '';
			content = quoteBlock ? `${quoteBlock}\n\n${prefix}` : prefix;
		}

		let nextPicked = [...picked];
		if (mentionAuthorName && target.authorMember) {
			nextPicked = withPicked(nextPicked, {
				id: target.authorMember.user_id,
				text: mentionAuthorName
			});
		}

		ontransfer({ content, picked: nextPicked });
		onclose();
	}

	function handleComposerKeyDown(event: KeyboardEvent) {
		if ((event.metaKey || event.ctrlKey) && event.key === 'Enter') {
			event.preventDefault();
			void handleSubmit();
		}
	}
</script>

{#if target}
	{#if mode === 'menu'}
		<div
			bind:this={containerEl}
			role="menu"
			tabindex={-1}
			aria-label={$t('issue.quoteComment.title')}
			class="fixed z-50 w-46 rounded-float border border-overlay-line bg-overlay p-1 shadow-overlay"
			style:left="{menuPos.left}px"
			style:top="{menuPos.top}px"
			oncontextmenu={(event) => event.preventDefault()}
		>
			<button
				type="button"
				role="menuitem"
				class="flex w-full items-center gap-2 rounded-control px-2.5 py-1.5 text-left text-label text-fg hover:bg-surface"
				onclick={openComposer}
			>
				<MessageSquareQuote class="h-3.5 w-3.5 shrink-0 text-primary" />
				<span>{$t('issue.quoteComment.quoteAndComment')}</span>
			</button>
			<button
				type="button"
				role="menuitem"
				class="flex w-full items-center gap-2 rounded-control px-2.5 py-1.5 text-left text-label text-fg hover:bg-surface"
				onclick={copySelection}
			>
				<Copy class="h-3.5 w-3.5 shrink-0 text-fg-muted" />
				<span>{$t('issue.quoteComment.copySelection')}</span>
			</button>
		</div>
	{:else}
		<div
			bind:this={containerEl}
			role="dialog"
			tabindex={-1}
			aria-label={$t('issue.quoteComment.title')}
			class="fixed z-50 rounded-float border border-overlay-line bg-overlay p-3 shadow-overlay"
			style:left="{composerPos.left}px"
			style:top="{composerPos.top}px"
			style:width="{composerWidth}px"
			onkeydown={handleComposerKeyDown}
		>
			<div class="mb-2 flex items-center justify-between gap-2">
				<div class="flex min-w-0 items-center gap-1.5">
					<MessageSquareQuote class="h-3.5 w-3.5 shrink-0 text-primary" />
					<span class="truncate text-label font-medium text-fg">
						{$t('issue.quoteComment.title')}
					</span>
					{#if authorDisplayName}
						<span class="truncate text-meta text-fg-muted">
							· {$t('issue.quoteComment.fromAuthor', { values: { author: authorDisplayName } })}
						</span>
					{:else if target.sourceKind === 'description'}
						<span class="truncate text-meta text-fg-muted">
							· {$t('issue.quoteComment.fromDescription')}
						</span>
					{/if}
				</div>
				<div class="flex shrink-0 items-center gap-1">
					<button
						type="button"
						class="inline-flex h-6 w-6 items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg"
						title={$t('issue.quoteComment.copySelection')}
						aria-label={$t('issue.quoteComment.copySelection')}
						onclick={copySelection}
					>
						<Copy class="h-3.5 w-3.5" />
					</button>
					<button
						type="button"
						class="inline-flex h-6 w-6 items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg"
						title={$t('issue.quoteComment.close')}
						aria-label={$t('issue.quoteComment.close')}
						onclick={onclose}
					>
						<X class="h-3.5 w-3.5" />
					</button>
				</div>
			</div>

			<div
				class="mb-2.5 rounded-control border-l-2 border-primary bg-surface px-2.5 py-1.5 text-meta text-fg-muted"
				title={target.quote}
			>
				<p class="line-clamp-3 whitespace-pre-wrap break-words">{target.quote}</p>
			</div>

			{#if canMentionAuthor && target.authorMember}
				<div class="mb-2 flex items-center gap-2">
					<button
						type="button"
						class="inline-flex items-center gap-1 rounded-control border px-2 py-0.5 text-meta transition-colors {mentionAuthor
							? 'border-primary bg-selected text-primary font-medium'
							: 'border-line bg-surface text-fg-muted hover:border-line-strong hover:text-fg'}"
						aria-pressed={mentionAuthor}
						onclick={() => (mentionAuthor = !mentionAuthor)}
					>
						{#if mentionAuthor}
							<Check class="h-3 w-3 shrink-0" />
						{:else}
							<AtSign class="h-3 w-3 shrink-0" />
						{/if}
						{#if isBotMember(target.authorMember)}
							<BotIcon class="h-3 w-3 shrink-0" title={$t('admin.botBadge')} />
						{/if}
						<span>
							{$t('issue.quoteComment.mentionAuthor', { values: { name: authorDisplayName } })}
						</span>
					</button>
				</div>
			{/if}

			<div class="relative">
				{#if showMentionDropdown && filteredMembers.length > 0}
					<div
						class="absolute bottom-full left-0 z-50 mb-1 max-h-44 w-60 overflow-y-auto rounded-float border border-overlay-line bg-overlay shadow-overlay"
					>
						{#each filteredMembers as member (member.user_id)}
							<button
								type="button"
								class="w-full px-3 py-1.5 text-left text-label text-fg hover:bg-surface"
								onclick={() => selectMention(member)}
							>
								<span class="inline-flex items-center gap-1 font-medium">
									{#if isBotMember(member)}
										<BotIcon class="h-3.5 w-3.5 text-fg-muted" title={$t('admin.botBadge')} />
									{/if}
									<span>{nameOrSomeone(member.name, $t)}</span>
								</span>
							</button>
						{/each}
					</div>
				{/if}

				<Textarea
					label={$t('issue.addComment')}
					bind:value={body}
					bind:element={textareaEl}
					rows={4}
					maxlength={5000}
					placeholder={$t('issue.commentPlaceholder')}
					disabled={submitting || uploadingPaste}
					oninput={handleInput}
					onpaste={handlePaste}
				/>
			</div>

			<div class="mt-2.5 flex flex-wrap items-center justify-between gap-2">
				<div class="flex items-center gap-2">
					<Button
						variant="text"
						size="sm"
						onclick={handleTransferToBottom}
						disabled={submitting || uploadingPaste}
					>
						<span class="inline-flex items-center gap-1">
							<ArrowDownToLine class="h-3.5 w-3.5" />
							<span>{$t('issue.quoteComment.moveToBottom')}</span>
						</span>
					</Button>
				</div>
				<div class="flex items-center gap-1.5">
					<Button variant="text" size="sm" onclick={onclose} disabled={submitting}>
						{$t('common.cancel')}
					</Button>
					<Button
						variant="primary"
						size="sm"
						onclick={handleSubmit}
						disabled={!body.trim() || submitting || uploadingPaste}
						loading={submitting || uploadingPaste}
					>
						{$t('issue.submitComment')}
					</Button>
				</div>
			</div>
			<p class="mt-1.5 text-caption text-fg-muted">
				{$t('issue.quoteComment.shortcutHint')}
			</p>
		</div>
	{/if}
{/if}
