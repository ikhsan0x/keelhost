// Small display helpers shared by the monitoring pages.

const UNITS = ['B', 'KiB', 'MiB', 'GiB', 'TiB'];

export function bytes(n: number | null | undefined): string {
	if (n === null || n === undefined) return '–';
	let v = n;
	let i = 0;
	while (v >= 1024 && i < UNITS.length - 1) {
		v /= 1024;
		i += 1;
	}
	return `${v < 10 && i > 0 ? v.toFixed(1) : Math.round(v)} ${UNITS[i]}`;
}

export function rate(bps: number | null | undefined): string {
	return bps === null || bps === undefined ? '–' : `${bytes(bps)}/s`;
}

export function pct(v: number | null | undefined, digits = 0): string {
	return v === null || v === undefined ? '–' : `${v.toFixed(digits)}%`;
}

export function share(used: number, total: number): number | null {
	return total > 0 ? (used / total) * 100 : null;
}

export const RANGES = ['1h', '6h', '24h', '7d'] as const;
export type Range = (typeof RANGES)[number];

/** A version that was live and then replaced is stored as rolled_back. */
export const deploymentState = (state: string) => (state === 'rolled_back' ? 'replaced' : state);

/** How a task run or its schedule stands. */
export const runState = (state: string) => state.charAt(0).toUpperCase() + state.slice(1);

export function duration(d: { created_at: number; finished_at?: number | null }): string {
	return d.finished_at == null ? '–' : `${d.finished_at - d.created_at}s`;
}
