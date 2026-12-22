<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import { resolve } from '$app/paths';
	import Sparkline from '#lib/components/Sparkline.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { bytes, pct, rate, share, type Range } from '#lib/format.ts';
	import { api, server, when, type Schemas } from '#lib/panel.svelte.ts';
	import Cpu from '@lucide/svelte/icons/cpu';
	import MemoryStick from '@lucide/svelte/icons/memory-stick';
	import HardDrive from '@lucide/svelte/icons/hard-drive';
	import Layers from '@lucide/svelte/icons/layers';
	import History from '@lucide/svelte/icons/history';
	import Plus from '@lucide/svelte/icons/plus';
	import ArrowUpRight from '@lucide/svelte/icons/arrow-up-right';
	import Box from '@lucide/svelte/icons/box';
	import TimeRange from '#lib/components/TimeRange.svelte';
	import Metric from '#lib/components/Metric.svelte';

	let range = $state<Range>('24h');
	const overview = $derived(server.overview);
	let series = $state<Schemas['HostPointView'][]>([]);
	const times = $derived(series.map((p) => p.at));
	let events = $state<Schemas['AuditEventView'][]>([]);
	let error = $state('');
	let auditError = $state('');
	$effect(() => {
		const query = { range };
		let stopped = false,
			timer: ReturnType<typeof setTimeout>;
		series = [];
		async function load() {
			const [metrics, audit] = await Promise.all([
				api.GET('/api/metrics/host', { params: { query } }),
				api.GET('/api/audit', { params: { query: { limit: 4 } } })
			]);
			if (stopped) return;
			series = metrics.data ?? [];
			events = audit.data?.events ?? [];
			error = metrics.data ? '' : 'Metrics unavailable';
			auditError = audit.data ? '' : 'Activity unavailable';
			timer = setTimeout(load, 10000);
		}
		void load();
		return () => {
			stopped = true;
			clearTimeout(timer);
		};
	});
	const host = $derived(overview?.host ?? null);
	const memPct = $derived(host ? share(host.mem_used, host.mem_total) : null);
	const diskPct = $derived(host ? share(host.disk_used, host.disk_total) : null);

	function health(a: Schemas['AppHealth']): { label: string; ok: boolean | null } {
		if (a.stopped) return { label: 'stopped', ok: null };
		if (a.up === false) return { label: a.status ? `down (HTTP ${a.status})` : 'down', ok: false };
		if (a.state && a.state !== 'running') return { label: a.state, ok: false };
		if (a.up === true) return { label: 'up', ok: true };
		return { label: a.state ?? 'not deployed', ok: null };
	}
</script>

<svelte:head><title>Dashboard · Keelhost</title></svelte:head>

<div class="row">
	<h1>Dashboard</h1>
	<a href={resolve('/?new=1')} class="button primary"><Plus size={17} />New app</a>
</div>
<p class="muted -mt-2">Server health and application performance.</p>
{#if host}
	<div class="tiles">
		<Metric label="CPU usage" icon={Cpu} value={pct(host.cpu_pct, 1)}>Load {host.load1.toFixed(2)}</Metric>
		<Metric label="Memory" icon={MemoryStick} value={bytes(host.mem_used)}>
			{pct(memPct)} of {bytes(host.mem_total)}
		</Metric>
		<Metric label="Disk usage" icon={HardDrive} value={bytes(host.disk_used)}>
			{pct(diskPct)} of {bytes(host.disk_total)}
		</Metric>
		<Metric
			label="Running apps"
			icon={Layers}
			value={overview?.apps.filter((a) => a.state === 'running').length ?? 0}
		>
			{overview?.apps.length} apps total
		</Metric>
	</div>
{:else if !overview && !server.failed}<div class="placeholder" role="status">Loading server…</div>
{:else}<p class="muted">No server samples available.</p>{/if}
<div class="split">
	<div class="card">
		<div class="row">
			<h2>Resource usage</h2>
			<TimeRange bind:range />
		</div>
		<div class="flex gap-5 my-4 text-xs">
			<span class="text-brand">● CPU</span><span class="text-violet-700">● Memory</span>
		</div>
		{#if series.length}
			<div class="flex gap-2 text-emerald-600">
				<div class="flex flex-col justify-between text-xs text-muted">
					{#each [100, 75, 50, 25, 0] as n}<span>{n}%</span>{/each}
				</div>
				<div class="min-w-0 flex-1">
					<Sparkline
						label="CPU"
						{times}
						max={100}
						height={174}
						values={series.map((p) => p.cpu_pct)}
						second={series.map((p) => share(p.mem_used, p.mem_total))}
						format={(n) => pct(n, 1)}
					/>
				</div>
			</div>
			<div class="row ml-10 text-[11px] text-muted mt-2">
				<span>{when(times[0])}</span><span>{when(times.at(-1))}</span>
			</div>
		{:else}<p class="muted">{error || 'Waiting for metrics…'}</p>{/if}
	</div>
	<div class="card">
		<div class="row mb-1">
			<h2>Recent activity</h2>
			<a href={resolve('/audit')} class="flex gap-1 text-xs">View all <ArrowUpRight size={15} /></a>
		</div>
		{#each events as e}
			<div class="flex items-center gap-3 py-3 border-b border-line last:border-none last:pb-0">
				<span class="chip rounded-full"><History size={16} /></span>
				<div class="text-[13px] min-w-0">
					<strong>{e.action}</strong>
					<p class="text-muted text-xs mt-1">{e.target || e.actor} · {when(e.at)}</p>
				</div>
			</div>
		{:else}<p class="muted">{auditError || 'No activity yet.'}</p>{/each}
	</div>
</div>
<div class="sheet">
	<div class="row p-5">
		<h2>Applications</h2>
		<a class="text-xs" href={resolve('/')}>View all apps →</a>
	</div>
	{#if overview?.apps.length}
		<Paged items={overview.apps} label="Applications">
			{#snippet children(rows)}
				<table class="responsive">
					<thead>
						<tr><th>App</th><th>Health</th><th>CPU</th><th>Memory</th><th>Restarts</th><th>Response</th></tr>
					</thead>
					<tbody>
						{#each rows as a (a.slug)}
							{@const h = health(a)}
							<tr>
								<td data-label="App">
									<a href={resolve('/apps/[slug]', { slug: a.slug })} class="flex gap-2 items-center">
										<span class="chip"><Box size={17} /></span>{a.slug}
									</a>
								</td>
								<td data-label="Health"><StatusBadge label={h.label} ok={h.ok} /></td>
								<td data-label="CPU">{pct(a.cpu_pct, 1)}</td>
								<td data-label="Memory">
									{bytes(a.mem_bytes)}{a.mem_limit_bytes ? ` / ${bytes(a.mem_limit_bytes)}` : ''}
								</td>
								<td data-label="Restarts">{a.restart_count ?? '–'}</td>
								<td data-label="Response">
									{a.latency_ms !== null && a.latency_ms !== undefined ? `${a.latency_ms} ms` : '–'}
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/snippet}
		</Paged>
	{:else}
		<p class="muted p-4">No apps yet.</p>
	{/if}
</div>
{#if overview?.open_alerts.length}
	<section class="card border-amber-200 bg-amber-50">
		<h2>Open alerts</h2>
		<ul>
			{#each overview.open_alerts as a (a.id)}
				<li>
					<strong>{a.subject}</strong>: {a.message} <span class="muted">since {when(a.opened_at)}</span>
				</li>
			{/each}
		</ul>
		<a href={resolve('/alerts')}>All alerts</a>
	</section>
{/if}

{#if host}<p class="muted">Swap {bytes(host.swap_used)} · Updated {when(host.at)}</p>{/if}
<div class="grid sm:grid-cols-2 card gap-5 text-brand">
	<figure>
		<figcaption>Network in · last {rate(series.at(-1)?.net_rx_bps)}</figcaption>
		<Sparkline {times} format={rate} label="Network received" values={series.map((p) => p.net_rx_bps)} />
	</figure>
	<figure>
		<figcaption>Network out · last {rate(series.at(-1)?.net_tx_bps)}</figcaption>
		<Sparkline {times} format={rate} label="Network sent" values={series.map((p) => p.net_tx_bps)} />
	</figure>
</div>
