import type { Component } from 'svelte';
import AppWindow from '@lucide/svelte/icons/app-window';
import Bell from '@lucide/svelte/icons/bell';
import BookOpen from '@lucide/svelte/icons/book-open';
import Bot from '@lucide/svelte/icons/bot';
import Briefcase from '@lucide/svelte/icons/briefcase';
import Building2 from '@lucide/svelte/icons/building-2';
import ClipboardCheck from '@lucide/svelte/icons/clipboard-check';
import Clock from '@lucide/svelte/icons/clock';
import Code from '@lucide/svelte/icons/code';
import Cpu from '@lucide/svelte/icons/cpu';
import ExternalLink from '@lucide/svelte/icons/external-link';
import Factory from '@lucide/svelte/icons/factory';
import FileText from '@lucide/svelte/icons/file-text';
import Flag from '@lucide/svelte/icons/flag';
import Folder from '@lucide/svelte/icons/folder';
import FolderKanban from '@lucide/svelte/icons/folder-kanban';
import Globe from '@lucide/svelte/icons/globe';
import House from '@lucide/svelte/icons/house';
import Kanban from '@lucide/svelte/icons/kanban';
import Landmark from '@lucide/svelte/icons/landmark';
import Layers from '@lucide/svelte/icons/layers';
import LayoutList from '@lucide/svelte/icons/layout-list';
import LayoutTemplate from '@lucide/svelte/icons/layout-template';
import Link from '@lucide/svelte/icons/link';
import ListChecks from '@lucide/svelte/icons/list-checks';
import MapPin from '@lucide/svelte/icons/map-pin';
import Package from '@lucide/svelte/icons/package';
import Puzzle from '@lucide/svelte/icons/puzzle';
import Repeat from '@lucide/svelte/icons/repeat';
import Settings from '@lucide/svelte/icons/settings';
import ShieldAlert from '@lucide/svelte/icons/shield-alert';
import ShoppingBag from '@lucide/svelte/icons/shopping-bag';
import ShoppingCart from '@lucide/svelte/icons/shopping-cart';
import SlidersHorizontal from '@lucide/svelte/icons/sliders-horizontal';
import Sparkles from '@lucide/svelte/icons/sparkles';
import Star from '@lucide/svelte/icons/star';
import Store from '@lucide/svelte/icons/store';
import Table2 from '@lucide/svelte/icons/table-2';
import Users from '@lucide/svelte/icons/users';
import Workflow from '@lucide/svelte/icons/workflow';
import Wrench from '@lucide/svelte/icons/wrench';
import type { GlyphName } from './rows';

export type GlyphComponent = Component<{ size?: number | string; 'aria-hidden'?: 'true' }>;

export const GLYPHS: Record<GlyphName, GlyphComponent> = {
	house: House,
	bell: Bell,
	'list-checks': ListChecks,
	clock: Clock,
	folder: Folder,
	'folder-kanban': FolderKanban,
	'layout-list': LayoutList,
	kanban: Kanban,
	repeat: Repeat,
	'table-2': Table2,
	'file-text': FileText,
	'app-window': AppWindow,
	settings: Settings,
	workflow: Workflow,
	bot: Bot,
	sparkles: Sparkles,
	landmark: Landmark,
	flag: Flag,
	users: Users,
	briefcase: Briefcase,
	link: Link,
	'external-link': ExternalLink,
	star: Star,
	'layout-template': LayoutTemplate,
	globe: Globe,
	puzzle: Puzzle,
	layers: Layers,
	'shield-alert': ShieldAlert,
	'sliders-horizontal': SlidersHorizontal,
	store: Store,
	'map-pin': MapPin,
	wrench: Wrench,
	package: Package,
	'shopping-bag': ShoppingBag,
	'shopping-cart': ShoppingCart,
	factory: Factory,
	'building-2': Building2,
	code: Code,
	cpu: Cpu,
	'book-open': BookOpen,
	'clipboard-check': ClipboardCheck
};
