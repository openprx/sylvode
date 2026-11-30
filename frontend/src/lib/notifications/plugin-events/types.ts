import type { PluginContributionItem, PluginContributionV3 } from '../../api/plugin-packages';

export const tones = [
	'chime_up',
	'chime_down',
	'bell',
	'ding',
	'knock',
	'pop',
	'alert',
	'soft'
] as const;
export type Tone = (typeof tones)[number];
export type Write = 'created' | 'changed';
export type Value = string | boolean | null;
export interface Subscription {
	id: string;
	read: string;
	on: Write[];
	fields: string[];
}
export interface EventKind {
	key: string;
	subscription: string;
	label: { en: string; zh?: string };
	sound: Tone;
	templates: { id: string; en: string; zh?: string }[];
}
export type Binding = Pick<
	PluginContributionItem,
	| 'key'
	| 'package_id'
	| 'name'
	| 'version'
	| 'generation'
	| 'package_sha256'
	| 'web_sha256'
	| 'grants'
> & {
	project_id: string;
	contribution: Pick<PluginContributionV3, 'id' | 'label' | 'view'> & {
		kind: 'background';
		slot: 'workspace.background';
	};
	preference: { hidden: boolean };
	subscriptions: Pick<Subscription, 'id' | 'read'>[];
	kinds: EventKind[];
};
export interface EventTuple {
	project_id: string;
	key: string;
	package_id: string;
	generation: number;
	rule: string;
	record_id: string;
}
export interface RecordEvent extends EventTuple {
	id: string;
	subscription: string;
	read: string;
	kind: string;
	sound: Tone;
	write: Write;
	form_key: string;
	field: string | null;
	from: Value;
	to: Value;
	transition: string | null;
	by_me: boolean;
	at: string;
}
export type Check =
	| { allowed: false }
	| { allowed: true; title: string; values: Record<string, string> };
export interface RuleDraft {
	subscription: string;
	write: Write;
	field: string | null;
	from: Exclude<Value, null>[] | null;
	to: Exclude<Value, null>[] | null;
	kind: string;
	sound: Tone;
	notify_actor: boolean;
	enabled: boolean;
}
export interface Rule extends RuleDraft {
	id: string;
	field_id: string | null;
	stale: boolean;
}
export type SoundPrefs = { muted: boolean; volume: number };
export const defaultSound: SoundPrefs = { muted: false, volume: 70 };
export const bindingKey = (b: { project_id: string; key: string }) =>
	JSON.stringify([b.project_id, b.key]);
export function tuple({
	project_id,
	key,
	package_id,
	generation,
	rule,
	record_id
}: EventTuple): EventTuple {
	return { project_id, key, package_id, generation, rule, record_id };
}
export function matches(
	binding: Binding,
	event: EventTuple & Pick<RecordEvent, 'subscription' | 'read' | 'kind'>
) {
	return (
		!binding.preference.hidden &&
		binding.package_id === event.package_id &&
		binding.generation === event.generation &&
		binding.key === event.key &&
		binding.project_id === event.project_id &&
		binding.grants.includes('ui.display') &&
		binding.grants.includes(`events:${event.subscription}`) &&
		binding.grants.includes(`read:${event.read}`) &&
		binding.subscriptions.some((s) => s.id === event.subscription && s.read === event.read) &&
		binding.kinds.some((k) => k.key === event.kind && k.subscription === event.subscription)
	);
}
