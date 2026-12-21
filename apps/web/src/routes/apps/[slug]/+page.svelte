<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import Sparkline from '#lib/components/Sparkline.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { bytes, pct, share } from '#lib/format.ts';
	import { api, server, guarded, message, when, type Schemas } from '#lib/panel.svelte.ts';
	import Cpu from '@lucide/svelte/icons/cpu';
	import MemoryStick from '@lucide/svelte/icons/memory-stick';
	import Timer from '@lucide/svelte/icons/timer';
	import Activity from '@lucide/svelte/icons/activity';
	import Box from '@lucide/svelte/icons/box';
	import LockKeyhole from '@lucide/svelte/icons/lock-keyhole';
	import Rocket from '@lucide/svelte/icons/rocket';
	import ArrowRight from '@lucide/svelte/icons/arrow-right';
	import Terminal from '@lucide/svelte/icons/terminal';
	import GitCommitHorizontal from '@lucide/svelte/icons/git-commit-horizontal';
	import ChevronRight from '@lucide/svelte/icons/chevron-right';
	import LayoutGrid from '@lucide/svelte/icons/layout-grid';
	import Braces from '@lucide/svelte/icons/braces';
	import HardDrive from '@lucide/svelte/icons/hard-drive';
	import TimeRange from '#lib/components/TimeRange.svelte';
	import Metric from '#lib/components/Metric.svelte';
	import { type Range } from '#lib/format.ts';

	const slug = $derived(page.params.slug ?? '');
	let app = $state<Schemas['AppDetail'] | null>(null);
	let error = $state('');
	let envName = $state('');
	let envValue = $state('');
	let buildLog = $state<{ id: number; text: string } | null>(null);
	let volumePath = $state('/data');
	let volumeMib = $state(1024);
	const tabs = [
		{ id: 'overview', name: 'Overview', icon: LayoutGrid },
		{ id: 'deployments', name: 'Deployments', icon: Rocket },
		{ id: 'logs', name: 'Build logs', icon: Terminal },
		{ id: 'environment', name: 'Environment', icon: Braces },
		{ id: 'storage', name: 'Storage', icon: HardDrive }
	];
	const tab = $derived(tabs.find((t) => t.id === page.url.searchParams.get('tab'))?.id ?? 'overview');
	const runtime = $derived(server.overview?.apps.find((a) => a.slug === slug));
	const builds = $derived(app?.deployments.filter((d) => d.source_commit) ?? []);
	const logId = $derived(
		builds.find((d) => String(d.id) === page.url.searchParams.get('deployment'))?.id ?? builds[0]?.id
	);
	const ms = (n?: number | null) => (n == null ? '–' : Number(n.toFixed(1)) + ' ms');
	const percent = (n: number) => pct(n, 1);
	const duration = (d: Schemas['DeploymentView']) =>
		d.finished_at == null ? '–' : d.finished_at - d.created_at + 's';
	let range = $state<Range>('24h');
	let metricError = $state('');
	let logError = $state('');
	let busy = $state(false);
	let saved = $state('');
	$effect(() => {
		if (saved) {
			const timeout = setTimeout(() => (saved = ''), 3500);
			return () => clearTimeout(timeout);
		}
	});
	let loading = $state(true);
	let timer: ReturnType<typeof setTimeout> | undefined;

	let generation = 0;
	let active = false;
	async function load() {
		const request = ++generation;
		const { data, error: err } = await api.GET('/api/apps/{slug}', { params: { path: { slug } } });
		if (!active || request !== generation) return;
		app = data ?? null;
		if (!data) error = message(err);
		clearTimeout(timer);
		// Keep polling while a job for this app is queued or running.
		if (data?.jobs.some((j) => j.state === 'queued' || j.state === 'running')) {
			timer = setTimeout(load, 2000);
		}
	}

	$effect(() => {
		active = true;
		void load();
		return () => {
			active = false;
			generation++;
			clearTimeout(timer);
			app = null;
			envValue = '';
			envName = '';
			error = '';
		};
	});

	let health = $state<Schemas['AppPointView'][]>([]);

	$effect(() => {
		if (tab !== 'overview') return;
		const route = { slug },
			query = { range };
		let cancelled = false;
		let refresh: ReturnType<typeof setTimeout>;
		loading = true;
		async function getMetrics() {
			const { data, error: err } = await api.GET('/api/metrics/apps/{slug}', {
				params: { path: route, query }
			});
			if (cancelled) return;
			health = data ?? [];
			metricError = data ? '' : message(err);
			loading = false;
			refresh = setTimeout(getMetrics, 10000);
		}
		void getMetrics();
		return () => {
			cancelled = true;
			clearTimeout(refresh);
		};
	});
	const uptime = $derived.by(() => {
		const probed = health.filter((p) => p.uptime_pct !== null && p.uptime_pct !== undefined);
		if (!probed.length) return null;
		return probed.reduce((sum, p) => sum + (p.uptime_pct ?? 0), 0) / probed.length;
	});

	async function act(run: () => Promise<{ data?: unknown; error?: unknown }>) {
		const { data, error: err } = await guarded(run);
		error = data !== undefined ? '' : message(err);
		if (active) await load();
		return data !== undefined;
	}

	const path = () => ({ params: { path: { slug } } });

	async function deploy() {
		if (!confirm('Deploy ' + slug + ' using the current configuration?')) return;
		busy = true;
		try {
			await act(() => api.POST('/api/apps/{slug}/deploy', path()));
		} finally {
			busy = false;
		}
	}

	async function setEnv(e: SubmitEvent) {
		e.preventDefault();
		const params = { path: { slug, name: envName } };
		if (await act(() => api.PUT('/api/apps/{slug}/env/{name}', { params, body: { value: envValue } }))) {
			saved = 'Variable saved. Deploy to apply changes.';
			envName = '';
			envValue = '';
		}
	}

	async function removeEnv(name: string) {
		if (!confirm('Remove ' + name + ' from ' + slug + '?')) return;
		await act(() => api.DELETE('/api/apps/{slug}/env/{name}', { params: { path: { slug, name } } }));
	}

	async function saveVolume(e: SubmitEvent) {
		e.preventDefault();
		const size_mib = app?.volume?.size_mib ?? volumeMib;
		if (
			await act(() => api.PUT('/api/apps/{slug}/volume', { ...path(), body: { path: volumePath, size_mib } }))
		)
			saved = 'Volume saved. Deploy to apply changes.';
	}

	$effect(() => {
		volumePath = app?.volume?.path ?? '/data';
	});

	function openLog(id: number) {
		void goto('?tab=logs&deployment=' + id);
	}
	$effect(() => {
		const id = logId;
		buildLog = null;
		logError = '';
		if (tab !== 'logs' || id == null) return;
		let cancelled = false;
		void api
			.GET('/api/apps/{slug}/deployments/{id}/build-log', { params: { path: { slug, id } } })
			.then(({ data, error: err }) => {
				if (cancelled) return;
				if (data) buildLog = { id, text: data.log };
				else logError = message(err);
			});
		return () => {
			cancelled = true;
		};
	});
	function sourceText(s: Schemas['SourceBody']): string {
		switch (s.kind) {
			case 'oci_image':
				return s.image;
			case 'git_dockerfile':
				return `${s.url} (${s.branch}, ${s.dockerfile ?? 'Dockerfile'})`;
			case 'static_site':
				return `${s.url} (${s.branch}, static site)`;
		}
	}

	async function remove() {
		const kept = app?.volume ? ' Its volume and the data in it stay on the server.' : '';
		if (!confirm(`Delete ${slug}? Its containers and settings are removed.${kept}`)) return;
		if (await act(() => api.DELETE('/api/apps/{slug}', path()))) await goto('/');
	}
</script>

<svelte:head><title>{slug} · Keelhost</title></svelte:head>

{#if saved}<div
		role="status"
		class="fixed bottom-6 right-6 ml-6 rounded-xl bg-forest text-white p-4 shadow-lg"
	>
		{saved}
	</div>{/if}
{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if app}
	{@const running = app.jobs.some((j) => j.state === 'queued' || j.state === 'running')}
	<div class="row">
		<div class="flex items-center gap-3 min-w-0">
			<span class="chip size-12 md:size-14 bg-forest text-lime-active"><Box size={26} /></span>
			<div class="min-w-0">
				<div class="row justify-start">
					<h1>{slug}</h1>
					<StatusBadge
						label={runtime?.up === false ? 'Down' : (runtime?.state ?? (app.live ? 'Live' : 'Not deployed'))}
						ok={runtime?.up ?? null}
					/>
				</div>
				<div class="flex flex-wrap gap-2 mt-1">
					{#each app.domains as domain}
						<a href={'https://' + domain} rel="noreferrer" class="muted flex gap-1 items-center break-all">
							<LockKeyhole size={13} />{domain}
						</a>
					{/each}
				</div>
			</div>
		</div>
		<div class="flex gap-2 max-sm:w-full">
			{#if builds.length}<a href="?tab=logs" class="button max-sm:flex-1">
					<Terminal size={16} />Build logs
				</a>{/if}
			<button class="primary max-sm:flex-1" disabled={busy || running} onclick={deploy}>
				<Rocket size={16} />{running ? 'In progress…' : app.live ? 'Redeploy' : 'Deploy'}
			</button>
		</div>
	</div>
	<nav
		aria-label="Application"
		class="flex overflow-x-auto justify-between gap-2 sm:justify-start sm:gap-4 border-b border-line mb-2"
	>
		{#each tabs as item}
			<a
				href={'?tab=' + item.id}
				data-sveltekit-noscroll
				aria-current={tab === item.id ? 'page' : undefined}
				class="inline-flex gap-2 items-center py-4 sm:px-1 text-[11px] sm:text-[13px] text-muted border-b-2 border-transparent aria-[current=page]:border-brand aria-[current=page]:text-brand hover:no-underline whitespace-nowrap"
			>
				<item.icon class="max-sm:hidden" size={16} />{item.name}
			</a>
		{/each}
	</nav>
	{#if tab === 'overview'}
		<div class="row">
			<h2>App health</h2>
			<TimeRange bind:range />
		</div>
		{#if loading}<div class="placeholder" role="status">Loading metrics…</div>
		{:else if metricError}<p class="error">{metricError}</p>
		{:else if health.length}
			{@const latest = health.at(-1)!}
			<div class="tiles">
				{#each [{ label: 'CPU usage', icon: Cpu, values: health.map((p) => p.cpu_pct), value: pct(latest.cpu_pct, 1), format: percent, color: 'text-emerald-600' }, { label: 'Memory', icon: MemoryStick, values: health.map((p) => p.mem_bytes), value: bytes(latest.mem_bytes), format: bytes, color: 'text-violet-500' }, { label: 'Response time', icon: Timer, values: health.map((p) => p.latency_ms ?? null), value: ms(latest.latency_ms), format: ms, color: 'text-amber-600' }, { label: 'Uptime', icon: Activity, values: health.map((p) => p.uptime_pct ?? null), value: pct(uptime, 2), format: percent, color: 'text-emerald-600' }] as metric}
					<Metric icon={metric.icon} label={metric.label} value={metric.value}>
						{#if metric.values.some((v) => v != null)}
							<div class={metric.color}>
								<Sparkline
									label={metric.label}
									values={metric.values}
									times={health.map((p) => p.at)}
									format={metric.format}
									max={metric.label === 'Uptime' ? 100 : undefined}
								/>
							</div>
						{:else}No samples yet{/if}
					</Metric>
				{/each}
			</div>
		{:else}<p class="card muted">No samples yet. They start once the app runs.</p>{/if}
		<div class="split">
			<div class="card">
				<div class="row mb-3">
					<h2>Recent deployments</h2>
					<a href="?tab=deployments" class="flex gap-2 items-center text-xs">
						View all <ArrowRight size={15} />
					</a>
				</div>
				{#each app.deployments.slice(0, 3) as d}
					<div class="flex items-center gap-3 py-3 border-b last:border-0 border-line">
						<span class="chip"><GitCommitHorizontal size={18} /></span>
						<div class="flex-1">
							<div class="flex gap-2 items-center flex-wrap">
								<strong>#{d.id}</strong><StatusBadge
									label={d.id === app.live?.id ? 'Live' : d.state}
									ok={d.id === app.live?.id ? true : d.error ? false : null}
								/>
							</div>
							<p class="mt-1 text-xs text-muted">{when(d.created_at)}</p>
						</div>
						<code class="hidden sm:block text-xs">{d.source_commit?.slice(0, 8)}</code>
						<small>{duration(d)}</small>
						{#if d.source_commit}<button class="plain" onclick={() => openLog(d.id)}>
								Logs <ChevronRight size={14} />
							</button>{/if}
					</div>
				{:else}<p class="muted">No deployments yet.</p>{/each}
			</div>
			<div class="card">
				<h2>Runtime</h2>
				<p class="muted mt-4">Source</p>
				<p class="text-[13px] font-medium mt-1">{sourceText(app.source)}</p>
				{#each [['Internal port', app.internal_port], ['Memory limit', app.limits.memory_mib + ' MiB'], ['Restarts', runtime?.restart_count ?? '–'], ['Volume', app.volume?.path ?? 'None']] as pair}
					<div class="row border-t border-line mt-3 pt-3 text-xs">
						<span class="text-muted">{pair[0]}</span><strong>{pair[1]}</strong>
					</div>
				{/each}
			</div>
		</div>
		<div class="row border-t border-line pt-4 mt-4">
			<h2>Danger zone</h2>
			<button class="danger" onclick={remove}>Delete app</button>
		</div>
	{:else if tab === 'logs'}
		<section class="card bg-forest text-white">
			<div class="row">
				<h2>Build logs</h2>
				{#if builds.length}<label>
						Deployment<select
							class="text-ink"
							value={logId}
							onchange={(e) => openLog(Number(e.currentTarget.value))}
						>
							{#each builds as d}<option value={d.id}>#{d.id} · {when(d.created_at)}</option>{/each}
						</select>
					</label>{/if}
			</div>
			{#if !builds.length}No build logs available for this source.
			{:else if logError}<p class="error">{logError}</p>
			{:else}<pre class="bg-black/20">{buildLog?.id === logId
						? buildLog?.text || 'Empty log'
						: 'Loading log…'}</pre>{/if}
		</section>
	{:else if tab === 'storage'}<section class="card max-w-xl">
			<h2>Volume</h2>
			{#if app.volume}
				<p>
					<code>{app.volume.path}</code>, {bytes(app.volume.size_mib * 1024 * 1024)}
					{#if app.volume.used_bytes !== null && app.volume.used_bytes !== undefined}
						· {bytes(app.volume.used_bytes)} used ({pct(
							share(app.volume.used_bytes, app.volume.size_mib * 1024 * 1024)
						)})
					{:else if app.volume.mounted === false}
						· <StatusBadge label="not mounted" ok={false} />
					{:else}
						· created on the next deploy
					{/if}
				</p>
			{:else}
				<p class="muted">
					No volume: everything the app writes is lost when it is redeployed. A volume keeps one directory
					across deploys.
				</p>
			{/if}
			<form class="card" onsubmit={saveVolume}>
				<label>Path inside the container <input bind:value={volumePath} required /></label>
				{#if !app.volume}
					<label>
						Size in MiB <input type="number" bind:value={volumeMib} min="64" max="1048576" required />
					</label>
				{/if}
				<p class="muted">
					Applies on the next deploy. The size is the disk quota and cannot be changed later from the panel.
				</p>
				<button type="submit">{app.volume ? 'Change path' : 'Add volume'}</button>
			</form>
		</section>{:else if tab === 'environment'}<section class="card max-w-xl">
			<h2>Environment</h2>
			<p class="muted">
				Values are stored encrypted and never shown again. Changes apply on the next deploy.
			</p>
			<ul>
				{#each app.env as name (name)}
					<li class="row py-2 border-b border-line">
						<code>{name}</code> <button onclick={() => removeEnv(name)}>Remove</button>
					</li>
				{/each}
			</ul>
			<form class="card" onsubmit={setEnv}>
				<label>Name <input bind:value={envName} required /></label>
				<label>Value <input type="password" bind:value={envValue} autocomplete="off" required /></label>
				<button type="submit">Save</button>
			</form>
		</section>{:else}<h2>Jobs</h2>
		{#if !app.jobs.length}<p class="muted">No jobs yet.</p>{:else}
			<div class="sheet">
				<table class="responsive">
					<thead><tr><th>Job</th><th>State</th><th>Updated</th><th>Error</th></tr></thead>
					<tbody>
						{#each app.jobs as job (job.id)}
							<tr>
								<td data-label="Job">{job.kind}</td><td data-label="State">{job.state}</td><td
									data-label="Updated"
								>
									{when(job.updated_at)}
								</td><td data-label="Error">{job.last_error ?? ''}</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}
		<h2>Deployments</h2>
		{#if !app.deployments.length}<p class="muted">No deployments yet.</p>{:else}
			<div class="sheet">
				<table class="responsive">
					<thead>
						<tr>
							<th>#</th><th>State</th><th>Commit</th><th>Image</th><th>Started</th><th>Duration</th><th>
								Error
							</th>
						</tr>
					</thead>
					<tbody>
						{#each app.deployments as d (d.id)}
							<tr>
								<td data-label="#">{d.id}</td><td data-label="State">{d.state}</td>
								<td data-label="Commit">
									{#if d.source_commit}
										<code title={d.source_commit}>{d.source_commit.slice(0, 12)}</code>
										<button onclick={() => openLog(d.id)}>Build log</button>
									{/if}
								</td>
								<td data-label="Image"><code>{d.image_digest ?? ''}</code></td><td data-label="Started">
									{when(d.created_at)}
								</td><td data-label="Duration">{duration(d)}</td><td data-label="Error">{d.error ?? ''}</td>
							</tr>
						{/each}
					</tbody>
				</table>
			</div>
		{/if}{/if}{:else if !error}<div class="placeholder" role="status">Loading application…</div>{/if}
