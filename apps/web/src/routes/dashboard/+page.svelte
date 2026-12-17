<script lang="ts">
	import Sparkline from '#lib/components/Sparkline.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { RANGES, bytes, pct, rate, share, type Range } from '#lib/format.ts';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';

	let overview = $state<Schemas['Overview'] | null>(null);
	let series = $state<Schemas['HostPointView'][]>([]);
	let range = $state<Range>('1h');
	let error = $state('');
	let timer: ReturnType<typeof setTimeout> | undefined;

	async function load() {
		const [o, s] = await Promise.all([
			api.GET('/api/overview'),
			api.GET('/api/metrics/host', { params: { query: { range } } })
		]);
		overview = o.data ?? null;
		series = s.data ?? [];
		error = o.data ? '' : 'Could not load the overview.';
		clearTimeout(timer);
		timer = setTimeout(load, 10_000);
	}

	$effect(() => {
		void range;
		void load();
		return () => clearTimeout(timer);
	});

	const host = $derived(overview?.host ?? null);
	const memPct = $derived(host ? share(host.mem_used, host.mem_total) : null);
	const diskPct = $derived(host ? share(host.disk_used, host.disk_total) : null);

	function health(a: Schemas['AppHealth']): { label: string; ok: boolean | null } {
		if (a.up === false) return { label: a.status ? `down (HTTP ${a.status})` : 'down', ok: false };
		if (a.state && a.state !== 'running') return { label: a.state, ok: false };
		if (a.up === true) return { label: 'up', ok: true };
		return { label: a.state ?? 'not deployed', ok: null };
	}
</script>

<svelte:head><title>Dashboard · Keelhost</title></svelte:head>

<h1>Dashboard</h1>
{#if error}<p class="error">{error}</p>{/if}

{#if overview?.open_alerts.length}
	<section class="alerts">
		<h2>Open alerts</h2>
		<ul>
			{#each overview.open_alerts as a (a.id)}
				<li><strong>{a.subject}</strong>: {a.message} <span class="muted">since {when(a.opened_at)}</span></li>
			{/each}
		</ul>
		<a href="/alerts">All alerts</a>
	</section>
{/if}

<h2>Server</h2>
{#if host}
	<div class="tiles">
		<div class="tile"><span class="muted">CPU</span><strong>{pct(host.cpu_pct)}</strong><span class="muted">load {host.load1.toFixed(2)}</span></div>
		<div class="tile"><span class="muted">Memory</span><strong>{pct(memPct)}</strong><span class="muted">{bytes(host.mem_used)} of {bytes(host.mem_total)}</span></div>
		<div class="tile"><span class="muted">Disk</span><strong>{pct(diskPct)}</strong><span class="muted">{bytes(host.disk_used)} of {bytes(host.disk_total)}</span></div>
		<div class="tile"><span class="muted">Swap</span><strong>{bytes(host.swap_used)}</strong><span class="muted">updated {when(host.at)}</span></div>
	</div>
{:else}
	<p class="muted">No samples yet. The first ones arrive a few seconds after the panel starts.</p>
{/if}

<div class="range" role="group" aria-label="Time range">
	{#each RANGES as r (r)}
		<button class:active={range === r} onclick={() => (range = r)}>{r}</button>
	{/each}
</div>
<div class="charts">
	<figure><figcaption>CPU %</figcaption><Sparkline label="CPU percent" max={100} values={series.map((p) => p.cpu_pct)} /></figure>
	<figure>
		<figcaption>Memory %</figcaption>
		<Sparkline label="Memory percent" max={100} values={series.map((p) => share(p.mem_used, p.mem_total))} />
	</figure>
	<figure>
		<figcaption>Network in · last {rate(series.at(-1)?.net_rx_bps)}</figcaption>
		<Sparkline label="Network received" values={series.map((p) => p.net_rx_bps)} />
	</figure>
	<figure>
		<figcaption>Network out · last {rate(series.at(-1)?.net_tx_bps)}</figcaption>
		<Sparkline label="Network sent" values={series.map((p) => p.net_tx_bps)} />
	</figure>
</div>

<h2>Apps</h2>
{#if overview?.apps.length}
	<table>
		<thead><tr><th>App</th><th>Health</th><th>CPU</th><th>Memory</th><th>Restarts</th><th>Response</th></tr></thead>
		<tbody>
			{#each overview.apps as a (a.slug)}
				{@const h = health(a)}
				<tr>
					<td><a href={`/apps/${a.slug}`}>{a.slug}</a></td>
					<td><StatusBadge label={h.label} ok={h.ok} /></td>
					<td>{pct(a.cpu_pct, 1)}</td>
					<td>{bytes(a.mem_bytes)}{a.mem_limit_bytes ? ` / ${bytes(a.mem_limit_bytes)}` : ''}</td>
					<td>{a.restart_count ?? '–'}</td>
					<td>{a.latency_ms !== null && a.latency_ms !== undefined ? `${a.latency_ms} ms` : '–'}</td>
				</tr>
			{/each}
		</tbody>
	</table>
{:else}
	<p class="muted">No apps yet.</p>
{/if}

<style>
	.tiles {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(10rem, 1fr));
		gap: 0.75rem;
	}
	.tile {
		display: grid;
		gap: 0.2rem;
		padding: 0.9rem;
		border: 1px solid var(--line);
		border-radius: 0.5rem;
	}
	.tile strong {
		font-size: 1.5rem;
	}
	.range {
		display: flex;
		gap: 0.4rem;
		margin: 1.25rem 0 0.5rem;
	}
	.range .active {
		font-weight: 600;
		outline: 2px solid #2563eb;
	}
	.charts {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(16rem, 1fr));
		gap: 0.75rem;
	}
	figure {
		margin: 0;
		padding: 0.75rem;
		border: 1px solid var(--line);
		border-radius: 0.5rem;
	}
	figcaption {
		font-size: 0.85rem;
		color: var(--muted);
	}
	.alerts {
		padding: 0.75rem 1rem;
		border: 1px solid var(--bad);
		border-radius: 0.5rem;
		margin-bottom: 1rem;
	}
	.alerts h2 {
		margin-top: 0;
	}
</style>
