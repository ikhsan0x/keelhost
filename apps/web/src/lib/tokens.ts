// What the panel says about the rights of API tokens (ADR-0034).
import { when, type Schemas } from '#lib/panel.svelte.ts';

type Right = Schemas['ApiRight'];

export const RIGHTS: { value: Right; name: string; text: string }[] = [
	{
		value: 'read',
		name: 'Read',
		text: 'See apps, deployments, jobs, metrics and alerts. No logs, and no values of environment variables.'
	},
	{ value: 'logs', name: 'Logs', text: 'Read what apps, builds and scheduled tasks print.' },
	{ value: 'deploy', name: 'Deploy', text: 'Deploy an app from its saved source, and roll back.' },
	{ value: 'operate', name: 'Operate', text: 'Stop, start and restart apps. Run a schedule or a backup now.' },
	{
		value: 'configure',
		name: 'Configure',
		text: 'Change apps and create new ones. Enough to run any program as an app and read all its data.'
	},
	{ value: 'data', name: 'Data', text: 'Read, change and delete files in volumes. Make and download database dumps.' }
];

export const rightName = (right: Right) => RIGHTS.find((r) => r.value === right)?.name ?? right;

export const LIFETIMES = [
	{ days: 7, name: '7 days' },
	{ days: 30, name: '30 days' },
	{ days: 90, name: '90 days' },
	{ days: 365, name: '1 year' }
];

export function scope(apps: string[] | null | undefined): string {
	if (!apps) return 'Every app';
	return apps.length ? apps.join(', ') : 'No app: each one it was for has been deleted';
}

/** Below this, the list points out that a token is about to end. */
const SOON_SECS = 14 * 24 * 3600;

export function ending(token: Schemas['ApiTokenView'], now = Date.now() / 1000): { label: string; ok: boolean | null } {
	if (token.expired) return { label: 'Expired', ok: false };
	const left = token.expires_at - now;
	const days = Math.max(1, Math.ceil(left / 86_400));
	if (left < SOON_SECS) return { label: `Ends in ${days} ${days === 1 ? 'day' : 'days'}`, ok: null };
	return { label: 'Active', ok: true };
}

export const used = (at: number | null | undefined) => (at ? `last used ${when(at)}` : 'never used');
