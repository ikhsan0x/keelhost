<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	import Sparkline from '#lib/components/Sparkline.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import Cache from '#lib/components/app/Cache.svelte';
	import BuildLogs from '#lib/components/app/BuildLogs.svelte';
	import Controls from '#lib/components/app/Controls.svelte';
	import Database from '#lib/components/app/Database.svelte';
	import Deployments from '#lib/components/app/Deployments.svelte';
	import Environment from '#lib/components/app/Environment.svelte';
	import Files from '#lib/components/app/Files.svelte';
	import RuntimeLogs from '#lib/components/app/RuntimeLogs.svelte';
	import Schedule from '#lib/components/app/Schedule.svelte';
	import Settings from '#lib/components/app/Settings.svelte';
	import Storage from '#lib/components/app/Storage.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { bytes, deploymentState, duration, pct } from '#lib/format.ts';
	import { api, server, message, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { sourceText } from '#lib/source.ts';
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
	import Settings2 from '@lucide/svelte/icons/settings-2';
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import CalendarClock from '@lucide/svelte/icons/calendar-clock';
	import DatabaseIcon from '@lucide/svelte/icons/database';
	import HardDrive from '@lucide/svelte/icons/hard-drive';
	import TimeRange from '#lib/components/TimeRange.svelte';
	import Metric from '#lib/components/Metric.svelte';
	import { type Range } from '#lib/format.ts';

	const slug = $derived(page.params.slug ?? '');
	let app = $state<Schemas['AppDetail'] | null>(null);
	let error = $state('');
	const tabs = [
		{ id: 'overview', name: 'Overview', icon: LayoutGrid },
		{ id: 'deployments', name: 'Deployments', icon: Rocket },
		{ id: 'logs', name: 'Logs', icon: Terminal },
		{ id: 'environment', name: 'Environment', icon: Braces },
		{ id: 'files', name: 'Files', icon: FolderOpen },
		{ id: 'storage', name: 'Storage', icon: HardDrive },
		{ id: 'database', name: 'Database', icon: DatabaseIcon },
		{ id: 'schedule', name: 'Schedule', icon: CalendarClock },
		{ id: 'settings', name: 'Settings', icon: Settings2 }
	];
	const tab = $derived(tabs.find((t) => t.id === page.url.searchParams.get('tab'))?.id ?? 'overview');
	const runtime = $derived(server.overview?.apps.find((a) => a.slug === slug));
	/** Whether this deployment built an image here: from Git, or a template. */
	const built = (d: Schemas['DeploymentView']) =>
		!d.rollback_of && (!!d.source_commit || app?.source.kind === 'template');
	const builds = $derived(app?.deployments.filter(built) ?? []);
	const logId = $derived(
		builds.find((d) => String(d.id) === page.url.searchParams.get('deployment'))?.id ?? builds[0]?.id
	);
	/** The Logs tab shows a build when the address names a deployment. */
	const showBuild = $derived(page.url.searchParams.has('deployment'));
	const status = $derived.by((): { label: string; ok: boolean | null } => {
		if (app?.stopped) return { label: 'Stopped', ok: null };
		// The overview is refreshed less often than the app.
		if (runtime?.stopped) return { label: 'Starting', ok: null };
		if (runtime?.up === false) return { label: 'Down', ok: false };
		return { label: runtime?.state ?? (app?.live ? 'Live' : 'Not deployed'), ok: runtime?.up ?? null };
	});
	const ms = (n?: number | null) => (n == null ? '–' : Number(n.toFixed(1)) + ' ms');
	const percent = (n: number) => pct(n, 1);
	let range = $state<Range>('24h');
	let metricError = $state('');
	let busy = $state(false);
	let loading = $state(true);
	let timer: ReturnType<typeof setTimeout> | undefined;

	let generation = 0;
	let active = false;
	async function load() {
		const request = ++generation;
		const { data, error: err } = await api.GET('/api/apps/{slug}', { params: { path: { slug } } });
		if (!active || request !== generation) return;
		app = data ?? null;
		error = data ? '' : message(err);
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

	const params = () => ({ params: { path: { slug } } });

	async function deploy() {
		const ok = await confirmAction({
			title: `Deploy ${slug}?`,
			body: 'A new version starts with the current configuration. It replaces the running version.',
			action: app?.live ? 'Redeploy' : 'Deploy'
		});
		if (!ok) return;
		busy = true;
		const started = await perform(
			() => api.POST('/api/apps/{slug}/deploy', params()),
			`Deployment of ${slug} started.`
		);
		if (started && active) await load();
		busy = false;
	}

	function openLog(id: number) {
		void goto('?tab=logs&deployment=' + id);
	}

	async function remove() {
		const kept =
			app?.volume || app?.database ? ' Its volumes and the data in them stay on the server.' : '';
		const ok = await confirmAction({
			title: `Delete ${slug}?`,
			body: `Its containers, domains and settings are removed. This cannot be undone.${kept}`,
			action: 'Delete app',
			danger: true,
			typeToConfirm: slug
		});
		if (!ok) return;
		const removed = await perform(
			() => api.DELETE('/api/apps/{slug}', params()),
			`Deleting ${slug}. It leaves the list in a moment.`
		);
		if (removed) await goto(resolve('/'));
	}
</script>

<svelte:head><title>{slug} · Keelhost</title></svelte:head>

{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if app}
	{@const running = app.jobs.some((j) => j.state === 'queued' || j.state === 'running')}
	<div class="row">
		<div class="flex items-center gap-3 min-w-0">
			<span class="chip size-12 md:size-14 bg-forest text-lime-active"><Box size={26} /></span>
			<div class="min-w-0">
				<div class="row justify-start">
					<h1>{slug}</h1>
					<StatusBadge label={status.label} ok={status.ok} />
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
		<div class="flex flex-wrap gap-2 max-sm:w-full">
			<Controls {app} {running} onchange={load} />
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
									label={d.id === app.live?.id ? 'Live' : deploymentState(d.state)}
									ok={d.id === app.live?.id ? true : d.error ? false : null}
								/>
							</div>
							<p class="mt-1 text-xs text-muted">{when(d.created_at)}</p>
						</div>
						<code class="hidden sm:block text-xs">{d.source_commit?.slice(0, 8)}</code>
						<small>{duration(d)}</small>
						{#if built(d)}<button class="plain" onclick={() => openLog(d.id)}>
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
	{:else if tab === 'logs'}
		{#if builds.length}
			<nav class="flex gap-2" aria-label="Kind of log">
				<a class="button" class:primary={!showBuild} aria-current={!showBuild} href="?tab=logs">App output</a>
				<a
					class="button"
					class:primary={showBuild}
					aria-current={showBuild}
					href={'?tab=logs&deployment=' + logId}
				>
					Build log
				</a>
			</nav>
		{/if}
		{#if showBuild}<BuildLogs {slug} {builds} {logId} onselect={openLog} />
		{:else}<RuntimeLogs {slug} live={!!app.live} stopped={app.stopped} />{/if}
	{:else if tab === 'files'}
		<Files {slug} volume={app.volume} folder={page.url.searchParams.get('path') ?? ''} />
	{:else if tab === 'storage'}
		<Storage {slug} volume={app.volume} fixed={app.source.kind === 'template'} onchange={load} />
	{:else if tab === 'environment'}
		<Environment {slug} names={app.env} onchange={load} />
	{:else if tab === 'database'}
		<Database {app} onchange={load} />
		<Cache {app} onchange={load} />
	{:else if tab === 'schedule'}
		<Schedule {slug} live={!!app.live} stopped={app.stopped} />
	{:else if tab === 'settings'}
		<Settings {app} onchange={load} />
		<div class="row card border-red-200">
			<div>
				<h2 class="text-red-800">Danger zone</h2>
				<p class="muted">
					Delete this application, its containers, domains and settings. This cannot be undone.
				</p>
			</div>
			<button class="danger" onclick={remove}>Delete app</button>
		</div>
	{:else}
		<Deployments {app} {running} onlog={openLog} onchange={load} />
	{/if}
{:else if !error}<div class="placeholder" role="status">Loading application…</div>{/if}
