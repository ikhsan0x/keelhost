// Charts for the static demo: smooth curves computed from the time, so a
// refresh shows the same history instead of a new random one.
import type { Schemas } from '#lib/panel.svelte.ts';
import { DAY, GIB, HOUR, MIB, now } from '#lib/demo/data.ts';

const RANGES: Record<string, { span: number; step: number }> = {
	'1h': { span: HOUR, step: 60 },
	'6h': { span: 6 * HOUR, step: 300 },
	'24h': { span: DAY, step: 600 },
	'7d': { span: 7 * DAY, step: HOUR }
};

/** A value around 0 (about -1 to 1) that depends only on time and seed. */
function wave(at: number, seed: number): number {
	const noise = Math.sin(at * 12.9898 + seed * 78.233) * 43758.5453;
	return (
		0.45 * Math.sin((at / DAY) * 2 * Math.PI + seed) +
		0.3 * Math.sin(at / 2900 + seed * 2) +
		0.25 * (2 * (noise - Math.floor(noise)) - 1)
	);
}

function times(range: string | null): number[] {
	const { span, step } = RANGES[range ?? '24h'] ?? RANGES['24h']!;
	const end = Math.floor(now() / step) * step;
	return Array.from({ length: span / step }, (_, i) => end - span + (i + 1) * step);
}

export function hostNow(at = now()): Schemas['HostNow'] {
	const cpu = 24 + 14 * wave(at, 1);
	return {
		at,
		cpu_pct: cpu,
		load1: cpu / 45,
		mem_used: Math.round((2.1 + 0.25 * wave(at, 2)) * GIB),
		mem_total: 4 * GIB,
		swap_used: 96 * MIB,
		disk_used: Math.round(31.4 * GIB),
		disk_total: 50 * GIB
	};
}

export function hostSeries(range: string | null): Schemas['HostPointView'][] {
	return times(range).map((at) => {
		const { swap_used: _, ...point } = hostNow(at);
		return {
			...point,
			net_rx_bps: Math.round((220 + 160 * wave(at, 3)) * 1024),
			net_tx_bps: Math.round((90 + 60 * wave(at, 4)) * 1024)
		};
	});
}

const seedOf = (slug: string) => [...slug].reduce((n, c) => n + c.charCodeAt(0), 0) % 97;

export function appPoint(slug: string, memoryMib: number, at = now()): Schemas['AppPointView'] {
	const seed = seedOf(slug);
	return {
		at,
		cpu_pct: 7 + (seed % 5) + 5 * wave(at, seed),
		mem_bytes: Math.round(memoryMib * MIB * (0.42 + 0.06 * wave(at, seed + 1))),
		latency_ms: Math.round(34 + (seed % 20) + 14 * wave(at, seed + 2)),
		uptime_pct: 100
	};
}

export function appSeries(
	slug: string,
	memoryMib: number,
	range: string | null,
	since: number,
	downSince: number | null
): Schemas['AppPointView'][] {
	return times(range)
		.filter((at) => at >= since)
		.map((at) => {
			const point = appPoint(slug, memoryMib, at);
			return downSince !== null && at >= downSince ? { ...point, latency_ms: null, uptime_pct: 0 } : point;
		});
}
