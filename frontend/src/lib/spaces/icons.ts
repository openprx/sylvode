import type { Component } from 'svelte';
import BookOpen from '@lucide/svelte/icons/book-open';
import Bot from '@lucide/svelte/icons/bot';
import Building2 from '@lucide/svelte/icons/building-2';
import Calendar from '@lucide/svelte/icons/calendar';
import ClipboardCheck from '@lucide/svelte/icons/clipboard-check';
import Code from '@lucide/svelte/icons/code';
import Cpu from '@lucide/svelte/icons/cpu';
import Factory from '@lucide/svelte/icons/factory';
import FileText from '@lucide/svelte/icons/file-text';
import Folder from '@lucide/svelte/icons/folder';
import Globe from '@lucide/svelte/icons/globe';
import Kanban from '@lucide/svelte/icons/kanban';
import Landmark from '@lucide/svelte/icons/landmark';
import Layers from '@lucide/svelte/icons/layers';
import LayoutTemplate from '@lucide/svelte/icons/layout-template';
import ListChecks from '@lucide/svelte/icons/list-checks';
import MapPin from '@lucide/svelte/icons/map-pin';
import Package from '@lucide/svelte/icons/package';
import Puzzle from '@lucide/svelte/icons/puzzle';
import Repeat from '@lucide/svelte/icons/repeat';
import ShieldAlert from '@lucide/svelte/icons/shield-alert';
import ShoppingBag from '@lucide/svelte/icons/shopping-bag';
import ShoppingCart from '@lucide/svelte/icons/shopping-cart';
import Sparkles from '@lucide/svelte/icons/sparkles';
import Store from '@lucide/svelte/icons/store';
import Table2 from '@lucide/svelte/icons/table-2';
import Workflow from '@lucide/svelte/icons/workflow';
import Wrench from '@lucide/svelte/icons/wrench';

export type SpaceIconComponent = Component<{
	size?: number | string;
	class?: string;
	'aria-hidden'?: boolean | 'true' | 'false';
}>;

export const SPACE_ICON_MAP: Record<string, SpaceIconComponent> = {
	folder: Folder,
	store: Store,
	'map-pin': MapPin,
	wrench: Wrench,
	layers: Layers,
	sparkles: Sparkles,
	package: Package,
	'shopping-bag': ShoppingBag,
	'shopping-cart': ShoppingCart,
	factory: Factory,
	calendar: Calendar,
	'clipboard-check': ClipboardCheck,
	'book-open': BookOpen,
	'shield-alert': ShieldAlert,
	code: Code,
	'building-2': Building2,
	cpu: Cpu,
	'list-checks': ListChecks,
	kanban: Kanban,
	repeat: Repeat,
	'table-2': Table2,
	'file-text': FileText,
	workflow: Workflow,
	globe: Globe,
	puzzle: Puzzle,
	landmark: Landmark,
	'layout-template': LayoutTemplate,
	bot: Bot,
	workspace: Sparkles
};

export const PICKABLE_SPACE_ICONS: readonly string[] = [
	'folder',
	'store',
	'map-pin',
	'wrench',
	'layers',
	'package',
	'shopping-bag',
	'shopping-cart',
	'factory',
	'building-2',
	'code',
	'cpu',
	'book-open',
	'clipboard-check',
	'shield-alert',
	'globe',
	'sparkles'
] as const;

export function resolveSpaceIcon(name: string | null | undefined): SpaceIconComponent {
	if (!name) return Folder;
	return SPACE_ICON_MAP[name.trim()] ?? Folder;
}
