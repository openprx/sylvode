<svelte:options runes />

<script lang="ts">
	import { t } from 'svelte-i18n';
	import {
		ArrowDown,
		ArrowLeftRight,
		ArrowUp,
		ChevronDown,
		Copy,
		Eye,
		EyeOff,
		FileDown,
		FileText,
		Link,
		MoreHorizontal,
		Plus,
		X
	} from '@lucide/svelte';
	import Button from '#lib/ui/button/Button.svelte';
	import Popover from '#lib/components/forms/Popover.svelte';
	import { fieldLabel } from '#lib/forms/field-options.js';
	import type { ViewFilterLogic, ViewFilterOperator } from '#lib/forms/page-types.js';
	import { inputValue, selectValue } from '#lib/forms/record-format.js';
	import { getFormsPageContext } from '#lib/forms/state/context.js';
	import {
		viewDraftFilterExpressionRecordIdsText,
		filterLabelSuffix
	} from '#lib/forms/view-draft-parse.js';

	const fp = getFormsPageContext();
	const s = fp.state;
	const {
		updateViewDraftFilterRootLogic,
		updateViewDraftFilterGroupLogic,
		toggleViewDraftFilterGroupDisabled,
		addViewDraftFilterGroup,
		removeViewDraftFilterGroup,
		canDuplicateViewDraftFilterGroup,
		duplicateViewDraftFilterGroup,
		canMergeViewDraftFilterGroup,
		mergeViewDraftFilterGroupWithPrevious,
		moveViewDraftFilterGroup,
		visibleViewDraftFilterGroups,
		hasReachedFilterLimit,
		updateViewDraftFilter,
		toggleViewDraftFilterDisabled,
		addViewDraftFilter,
		removeViewDraftFilter,
		duplicateViewDraftFilter,
		canSplitViewDraftFilterToGroup,
		splitViewDraftFilterToGroup,
		moveViewDraftFilter
	} = fp.viewDraftFilters;
	const {
		viewDraftFilterMatchCount,
		viewDraftFilterGroupMatchCount,
		viewDraftFilterExpressionRecords,
		exportViewDraftFilterExpressionCsv,
		exportViewDraftFilterExpressionJson
	} = fp.filterExpressionExport;

	let exportOpen = $state(false);
	let exportButton = $state<HTMLButtonElement | null>(null);

	let activeGroupMenu = $state<number | null>(null);
	let groupMenuAnchor = $state<HTMLElement | null>(null);

	let activeRowMenu = $state<{ groupIndex: number; filterIndex: number } | null>(null);
	let rowMenuAnchor = $state<HTMLElement | null>(null);

	const menuItemClass =
		'flex min-h-8 w-full items-center gap-2 rounded-row px-2.5 py-1.5 text-left text-meta text-fg hover:bg-surface disabled:cursor-not-allowed disabled:text-fg-muted';

	function toggleGroupMenu(groupIndex: number, event: MouseEvent) {
		const target = event.currentTarget as HTMLElement;
		if (activeGroupMenu === groupIndex) {
			activeGroupMenu = null;
			groupMenuAnchor = null;
			return;
		}
		activeGroupMenu = groupIndex;
		groupMenuAnchor = target;
	}

	function toggleRowMenu(groupIndex: number, filterIndex: number, event: MouseEvent) {
		const target = event.currentTarget as HTMLElement;
		if (activeRowMenu?.groupIndex === groupIndex && activeRowMenu?.filterIndex === filterIndex) {
			activeRowMenu = null;
			rowMenuAnchor = null;
			return;
		}
		activeRowMenu = { groupIndex, filterIndex };
		rowMenuAnchor = target;
	}

	const groups = $derived(visibleViewDraftFilterGroups());
	const activeGroup = $derived(activeGroupMenu !== null ? (groups[activeGroupMenu] ?? null) : null);
	const activeRowGroup = $derived(
		activeRowMenu ? (groups[activeRowMenu.groupIndex] ?? null) : null
	);
	const activeRowFilter = $derived(
		activeRowMenu && activeRowGroup
			? (activeRowGroup.filters[activeRowMenu.filterIndex] ?? null)
			: null
	);
</script>

<div class="space-y-2.5" data-view-filter-editor>
	<div class="flex flex-wrap items-center justify-between gap-2">
		<h5 class="text-meta font-semibold text-fg-muted">
			{$t('forms.filterConditions')}
		</h5>

		<div class="flex flex-wrap gap-2">
			<Button
				size="sm"
				variant="secondary"
				onclick={() => addViewDraftFilter(0)}
				disabled={hasReachedFilterLimit()}
			>
				<Plus class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
				{$t('forms.addFilter')}
			</Button>

			<Button
				size="sm"
				variant="secondary"
				onclick={addViewDraftFilterGroup}
				disabled={s.viewDraft.filterGroups.length >= 5}
			>
				<Plus class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
				{$t('forms.addFilterGroup')}
			</Button>
		</div>
	</div>

	{#if groups.every((group) => group.filters.length === 0)}
		<p
			class="rounded-card border border-dashed border-input bg-raised px-3 py-2 text-meta text-fg-muted"
		>
			{$t('forms.noFilterConditions')}
		</p>
	{/if}

	{#if groups.some((group) => group.filters.length > 0)}
		{@const expressionMatchingRecords = viewDraftFilterExpressionRecords()}
		{@const expressionMatchCount = expressionMatchingRecords?.length ?? null}
		{@const expressionRecordIdsText =
			viewDraftFilterExpressionRecordIdsText(expressionMatchingRecords)}

		<div class="flex flex-wrap items-end justify-between gap-2">
			<div class="flex flex-wrap items-end gap-2">
				{#if groups.length > 1}
					<label class="block min-w-44 space-y-1">
						<span class="text-meta font-medium text-fg-muted">{$t('forms.filterGroupLogic')}</span>
						<select
							value={s.viewDraft.filterRootLogic}
							onchange={(event) =>
								updateViewDraftFilterRootLogic(selectValue(event) as ViewFilterLogic)}
							class="w-full rounded-control border border-input bg-field px-3 py-1.5 text-label text-fg"
						>
							<option value="all">{$t('forms.filterGroupsMatchAll')}</option>
							<option value="any">{$t('forms.filterGroupsMatchAny')}</option>
						</select>
					</label>
				{/if}

				<span
					class="rounded-control border border-line bg-surface px-2.5 py-1.5 text-meta font-semibold text-fg-muted"
					data-filter-expression-match-count
					data-record-count={expressionMatchCount ?? ''}
				>
					{expressionMatchCount === null
						? $t('forms.filterMatchCountPending')
						: $t('forms.filterExpressionMatchCount', {
								values: { count: expressionMatchCount }
							})}
				</span>
			</div>

			<div>
				<button
					type="button"
					bind:this={exportButton}
					class="inline-flex h-8 items-center gap-1.5 rounded-control border border-input bg-raised px-2.5 text-meta font-medium text-fg hover:bg-surface disabled:bg-surface disabled:text-fg-muted"
					disabled={!expressionRecordIdsText}
					aria-haspopup="menu"
					aria-expanded={exportOpen}
					data-filter-export-trigger
					onclick={() => (exportOpen = !exportOpen)}
				>
					<FileDown class="h-3.5 w-3.5" aria-hidden="true" />
					<span>{$t('forms.ux.exportFilteredResults')}</span>
					<ChevronDown class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
				</button>

				<Popover
					open={exportOpen}
					anchor={exportButton}
					onclose={() => (exportOpen = false)}
					role="menu"
					label={$t('forms.ux.exportFilteredResults')}
					align="end"
					width={180}
					testId="filter-export-menu"
				>
					<div class="space-y-0.5" role="none">
						<button
							type="button"
							role="menuitem"
							class={menuItemClass}
							data-filter-expression-export-csv
							onclick={() => {
								exportOpen = false;
								exportViewDraftFilterExpressionCsv(expressionMatchingRecords);
							}}
						>
							<FileDown class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
							<span>{$t('forms.ux.exportFilteredCsv')}</span>
						</button>

						<button
							type="button"
							role="menuitem"
							class={menuItemClass}
							data-filter-expression-export-json
							onclick={() => {
								exportOpen = false;
								exportViewDraftFilterExpressionJson(expressionMatchingRecords);
							}}
						>
							<FileText class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
							<span>{$t('forms.ux.exportFilteredJson')}</span>
						</button>
					</div>
				</Popover>
			</div>
		</div>
	{/if}

	{#each groups as group, groupIndex (groupIndex)}
		{@const groupMatchCount = viewDraftFilterGroupMatchCount(group)}

		<div
			class={`space-y-2 rounded-card border border-line bg-raised p-2.5 ${
				group.disabled ? 'opacity-70 ring-1 ring-warning' : ''
			}`}
			data-filter-group-disabled-state={group.disabled ? 'true' : 'false'}
		>
			<div class="flex flex-wrap items-end justify-between gap-2">
				<div class="flex flex-wrap items-end gap-2">
					<label class="min-w-36 space-y-1">
						<span class="text-meta font-medium text-fg-muted"
							>{$t('forms.filterGroup')} {groupIndex + 1}</span
						>
						<select
							value={group.logic}
							onchange={(event) =>
								updateViewDraftFilterGroupLogic(groupIndex, selectValue(event) as ViewFilterLogic)}
							class="w-full rounded-control border border-input bg-field px-3 py-1.5 text-label text-fg"
						>
							<option value="all">{$t('forms.filterMatchAll')}</option>
							<option value="any">{$t('forms.filterMatchAny')}</option>
						</select>
					</label>

					<Button
						size="sm"
						variant="secondary"
						onclick={() => addViewDraftFilter(groupIndex)}
						disabled={hasReachedFilterLimit()}
					>
						<Plus class="mr-1.5 h-3.5 w-3.5" aria-hidden="true" />
						{$t('forms.addFilter')}
					</Button>

					<span
						class="rounded-control border border-line bg-nav px-2.5 py-1.5 text-meta font-medium text-fg-muted"
						data-filter-group-match-count={groupIndex + 1}
						data-record-count={groupMatchCount ?? ''}
					>
						{groupMatchCount === null
							? $t('forms.filterMatchCountPending')
							: $t('forms.filterMatchCount', {
									values: { count: groupMatchCount }
								})}
					</span>
				</div>

				<div class="flex items-center gap-1">
					<button
						type="button"
						class="inline-flex h-8 w-8 items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg"
						aria-label={`${$t('forms.ux.filterMoreActions')} ${groupIndex + 1}`}
						title={$t('forms.ux.filterMoreActions')}
						aria-haspopup="menu"
						aria-expanded={activeGroupMenu === groupIndex}
						data-filter-group-more={groupIndex + 1}
						onclick={(event) => toggleGroupMenu(groupIndex, event)}
					>
						<MoreHorizontal class="h-4 w-4" aria-hidden="true" />
					</button>

					{#if s.viewDraft.filterGroups.length > 1}
						<button
							type="button"
							class="inline-flex h-8 w-8 items-center justify-center rounded-control text-fg-muted hover:bg-danger-soft hover:text-danger"
							onclick={() => removeViewDraftFilterGroup(groupIndex)}
							aria-label={$t('forms.removeFilterGroup')}
							title={$t('forms.removeFilterGroup')}
							data-filter-group-remove={groupIndex + 1}
						>
							<X class="h-4 w-4" aria-hidden="true" />
						</button>
					{/if}
				</div>
			</div>

			{#each group.filters as filter, filterIndex (filterIndex)}
				{@const filterMatchCount = viewDraftFilterMatchCount(filter)}

				<div
					class={`grid gap-2 rounded-card border border-line bg-nav p-2 sm:grid-cols-[minmax(0,1fr)_140px_minmax(0,1fr)_auto_auto_auto] ${
						filter.disabled ? 'opacity-70 ring-1 ring-warning' : ''
					}`}
					data-filter-disabled-state={filter.disabled ? 'true' : 'false'}
				>
					<label class="space-y-1">
						<span class="text-meta font-medium text-fg-muted"
							>{$t('forms.filterField')}
							{filterLabelSuffix(groupIndex, filterIndex)}</span
						>
						<select
							value={filter.field}
							onchange={(event) =>
								updateViewDraftFilter(filterIndex, { field: selectValue(event) }, groupIndex)}
							class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-label text-fg"
						>
							<option value="">{$t('forms.viewNoRule')}</option>
							{#each s.queryableFields as field (field.key)}
								<option value={field.key}>{fieldLabel(field)}</option>
							{/each}
						</select>
					</label>

					<label class="space-y-1">
						<span class="text-meta font-medium text-fg-muted"
							>{$t('forms.filterOperator')}
							{filterLabelSuffix(groupIndex, filterIndex)}</span
						>
						<select
							value={filter.operator}
							disabled={!filter.field}
							onchange={(event) =>
								updateViewDraftFilter(
									filterIndex,
									{ operator: selectValue(event) as ViewFilterOperator },
									groupIndex
								)}
							class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-label text-fg disabled:bg-surface disabled:text-fg-muted"
						>
							<option value="contains">{$t('forms.filterContains')}</option>
							<option value="equals">{$t('forms.filterEquals')}</option>
							<option value="not_equals">{$t('forms.filterNotEquals')}</option>
							<option value="not_empty">{$t('forms.filterNotEmpty')}</option>
						</select>
					</label>

					<label class="space-y-1">
						<span class="text-meta font-medium text-fg-muted"
							>{$t('forms.filterValue')}
							{filterLabelSuffix(groupIndex, filterIndex)}</span
						>
						<input
							class="w-full rounded-control border border-input bg-field px-2.5 py-1.5 text-label text-fg disabled:bg-surface disabled:text-fg-muted"
							value={filter.value}
							disabled={!filter.field || filter.operator === 'not_empty'}
							oninput={(event) =>
								updateViewDraftFilter(filterIndex, { value: inputValue(event) }, groupIndex)}
						/>
					</label>

					<span
						class="self-end rounded-control border border-line bg-raised px-2 py-1.5 text-meta font-medium text-fg-muted"
						data-filter-match-count={`${groupIndex + 1}.${filterIndex + 1}`}
						data-record-count={filterMatchCount ?? ''}
					>
						{filterMatchCount === null
							? $t('forms.filterMatchCountPending')
							: $t('forms.filterMatchCount', {
									values: { count: filterMatchCount }
								})}
					</span>

					<button
						type="button"
						class="inline-flex h-8 w-8 self-end items-center justify-center rounded-control text-fg-muted hover:bg-surface hover:text-fg"
						aria-label={`${$t('forms.ux.filterMoreActions')} ${filterLabelSuffix(groupIndex, filterIndex)}`}
						title={$t('forms.ux.filterMoreActions')}
						aria-haspopup="menu"
						aria-expanded={activeRowMenu?.groupIndex === groupIndex &&
							activeRowMenu?.filterIndex === filterIndex}
						data-filter-more={`${groupIndex + 1}.${filterIndex + 1}`}
						onclick={(event) => toggleRowMenu(groupIndex, filterIndex, event)}
					>
						<MoreHorizontal class="h-4 w-4" aria-hidden="true" />
					</button>

					<button
						type="button"
						class="inline-flex h-8 w-8 self-end items-center justify-center rounded-control text-fg-muted hover:bg-danger-soft hover:text-danger"
						onclick={() => removeViewDraftFilter(filterIndex, groupIndex)}
						aria-label={$t('forms.removeFilter')}
						title={$t('forms.removeFilter')}
						data-filter-remove={`${groupIndex + 1}.${filterIndex + 1}`}
					>
						<X class="h-4 w-4" aria-hidden="true" />
					</button>
				</div>
			{/each}
		</div>
	{/each}

	<Popover
		open={activeGroupMenu !== null && activeGroup !== null}
		anchor={groupMenuAnchor}
		onclose={() => (activeGroupMenu = null)}
		role="menu"
		label={$t('forms.ux.filterMoreActions')}
		align="end"
		width={200}
		testId="filter-group-actions-menu"
	>
		{#if activeGroupMenu !== null && activeGroup}
			{@const gIdx = activeGroupMenu}
			<div class="space-y-0.5" role="none">
				<button
					type="button"
					role="menuitem"
					class={menuItemClass}
					data-filter-group-toggle-disabled={gIdx + 1}
					onclick={() => {
						activeGroupMenu = null;
						toggleViewDraftFilterGroupDisabled(gIdx);
					}}
				>
					{#if activeGroup.disabled}
						<Eye class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.enableFilterGroup')}</span>
					{:else}
						<EyeOff class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.disableFilterGroup')}</span>
					{/if}
				</button>

				<button
					type="button"
					role="menuitem"
					class={menuItemClass}
					disabled={!canDuplicateViewDraftFilterGroup(gIdx)}
					data-filter-group-duplicate={gIdx + 1}
					onclick={() => {
						activeGroupMenu = null;
						duplicateViewDraftFilterGroup(gIdx);
					}}
				>
					<Copy class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
					<span>{$t('forms.duplicateFilterGroup')}</span>
				</button>

				{#if canMergeViewDraftFilterGroup(gIdx)}
					<button
						type="button"
						role="menuitem"
						class={menuItemClass}
						data-filter-group-merge-previous={gIdx + 1}
						onclick={() => {
							activeGroupMenu = null;
							mergeViewDraftFilterGroupWithPrevious(gIdx);
						}}
					>
						<Link class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.mergeFilterGroup')}</span>
					</button>
				{/if}

				<button
					type="button"
					role="menuitem"
					class={menuItemClass}
					disabled={gIdx === 0}
					data-filter-group-move-up={gIdx + 1}
					onclick={() => {
						activeGroupMenu = null;
						moveViewDraftFilterGroup(gIdx, -1);
					}}
				>
					<ArrowUp class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
					<span>{$t('forms.moveFilterGroupUp')}</span>
				</button>

				<button
					type="button"
					role="menuitem"
					class={menuItemClass}
					disabled={gIdx >= groups.length - 1}
					data-filter-group-move-down={gIdx + 1}
					onclick={() => {
						activeGroupMenu = null;
						moveViewDraftFilterGroup(gIdx, 1);
					}}
				>
					<ArrowDown class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
					<span>{$t('forms.moveFilterGroupDown')}</span>
				</button>
			</div>
		{/if}
	</Popover>

	<Popover
		open={activeRowMenu !== null && activeRowFilter !== null}
		anchor={rowMenuAnchor}
		onclose={() => (activeRowMenu = null)}
		role="menu"
		label={$t('forms.ux.filterMoreActions')}
		align="end"
		width={200}
		testId="filter-row-actions-menu"
	>
		{#if activeRowMenu && activeRowGroup && activeRowFilter}
			{@const gIdx = activeRowMenu.groupIndex}
			{@const fIdx = activeRowMenu.filterIndex}
			<div class="space-y-0.5" role="none">
				<button
					type="button"
					role="menuitem"
					class={menuItemClass}
					data-filter-toggle-disabled={`${gIdx + 1}.${fIdx + 1}`}
					onclick={() => {
						activeRowMenu = null;
						toggleViewDraftFilterDisabled(gIdx, fIdx);
					}}
				>
					{#if activeRowFilter.disabled}
						<Eye class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.enableFilter')}</span>
					{:else}
						<EyeOff class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.disableFilter')}</span>
					{/if}
				</button>

				<button
					type="button"
					role="menuitem"
					class={menuItemClass}
					disabled={hasReachedFilterLimit()}
					data-filter-duplicate={`${gIdx + 1}.${fIdx + 1}`}
					onclick={() => {
						activeRowMenu = null;
						duplicateViewDraftFilter(gIdx, fIdx);
					}}
				>
					<Copy class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
					<span>{$t('forms.duplicateFilter')}</span>
				</button>

				{#if canSplitViewDraftFilterToGroup(gIdx, fIdx)}
					<button
						type="button"
						role="menuitem"
						class={menuItemClass}
						data-filter-split-group={`${gIdx + 1}.${fIdx + 1}`}
						onclick={() => {
							activeRowMenu = null;
							splitViewDraftFilterToGroup(gIdx, fIdx);
						}}
					>
						<ArrowLeftRight class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
						<span>{$t('forms.splitFilterToGroup')}</span>
					</button>
				{/if}

				<button
					type="button"
					role="menuitem"
					class={menuItemClass}
					disabled={fIdx === 0}
					data-filter-move-up={`${gIdx + 1}.${fIdx + 1}`}
					onclick={() => {
						activeRowMenu = null;
						moveViewDraftFilter(gIdx, fIdx, -1);
					}}
				>
					<ArrowUp class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
					<span>{$t('forms.moveFilterUp')}</span>
				</button>

				<button
					type="button"
					role="menuitem"
					class={menuItemClass}
					disabled={fIdx >= activeRowGroup.filters.length - 1}
					data-filter-move-down={`${gIdx + 1}.${fIdx + 1}`}
					onclick={() => {
						activeRowMenu = null;
						moveViewDraftFilter(gIdx, fIdx, 1);
					}}
				>
					<ArrowDown class="h-3.5 w-3.5 text-fg-muted" aria-hidden="true" />
					<span>{$t('forms.moveFilterDown')}</span>
				</button>
			</div>
		{/if}
	</Popover>
</div>
