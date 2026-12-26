import type { Schemas } from '#lib/panel.svelte.ts';

type View = Schemas['FirewallView'];
type Port = Schemas['ListeningPort'];
export type OpenPort = Schemas['OpenPort'];
export type FirewallSettings = Schemas['FirewallSettings'];

/** Names for ports people recognize by their service. */
const SERVICES: Record<number, string> = {
	21: 'FTP',
	25: 'SMTP',
	53: 'DNS',
	3000: 'web app',
	3306: 'MySQL',
	5432: 'PostgreSQL',
	6379: 'Redis',
	8080: 'web app',
	9000: 'web app',
	27017: 'MongoDB',
	51820: 'WireGuard'
};

export const service = (port: number): string => SERVICES[port] ?? '';

export const portRange = (rule: Pick<OpenPort, 'first' | 'last'>): string =>
	rule.first === rule.last ? String(rule.first) : `${rule.first}-${rule.last}`;

/** `8080` or `8000-8010`; null for anything else. */
export function parsePorts(raw: string): { first: number; last: number } | null {
	const match = /^\s*(\d{1,5})\s*(?:-\s*(\d{1,5})\s*)?$/.exec(raw);
	if (!match) return null;
	const first = Number(match[1]);
	const last = Number(match[2] ?? match[1]);
	return first >= 1 && last >= first && last <= 65535 ? { first, last } : null;
}

/** Splits what was typed at commas, spaces and new lines. */
export const parseAddresses = (raw: string): string[] => raw.split(/[\s,]+/).filter(Boolean);

export type Reach = { always: boolean; rule?: OpenPort };

/** What lets `port` through while the firewall is on; null if nothing does. */
export function reach(view: View, port: Port): Reach | null {
	const web = view.web_ports.includes(port.port) && (port.transport === 'tcp' || port.port === 443);
	const ssh = port.transport === 'tcp' && view.ssh_ports.includes(port.port);
	if (web || ssh) return { always: true };
	const rule = view.settings.allow.find(
		(r) => r.transport === port.transport && r.first <= port.port && port.port <= r.last
	);
	return rule ? { always: false, rule } : null;
}

/** `45 minutes` or `23 hours`, rounded up. */
export function timeLeft(seconds: number): string {
	const minutes = Math.max(1, Math.ceil(seconds / 60));
	const [n, unit] = minutes < 90 ? [minutes, 'minute'] : [Math.ceil(minutes / 60), 'hour'];
	return `${n} ${unit}${n === 1 ? '' : 's'}`;
}
