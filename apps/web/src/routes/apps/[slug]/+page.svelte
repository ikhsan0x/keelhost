<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import Sparkline from '#lib/components/Sparkline.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { bytes, pct, share } from '#lib/format.ts';
	import { api, guarded, message, when, type Schemas } from '#lib/panel.svelte.ts';

	const slug = $derived(page.params.slug ?? '');
	let app = $state<Schemas['AppDetail'] | null>(null);
	let error = $state('');
	let envName = $state('');
	let envValue = $state('');
	let buildLog = $state<{ id: number; text: string } | null>(null);
	let volumePath = $state('/data');
	let volumeMib = $state(1024);
	let timer: ReturnType<typeof setTimeout> | undefined;

	async function load() {
		const { data, error: err } = await api.GET('/api/apps/{slug}', { params: { path: { slug } } });
		app = data ?? null;
		if (!data) error = message(err);
		clearTimeout(timer);
		// Keep polling while a job for this app is queued or running.
		if (data?.jobs.some((j) => j.state === 'queued' || j.state === 'running')) {
			timer = setTimeout(load, 2000);
		}
	}

	$effect(() => {
		void load();
		return () => clearTimeout(timer);
	});

	let health = $state<Schemas['AppPointView'][]>([]);

	$effect(() => {
		void api
			.GET('/api/metrics/apps/{slug}', { params: { path: { slug }, query: { range: '24h' } } })
			.then(({ data }) => (health = data ?? []));
	});

	const uptime = $derived.by(() => {
		const probed = health.filter((p) => p.uptime_pct !== null && p.uptime_pct !== undefined);
		if (!probed.length) return null;
		return probed.reduce((sum, p) => sum + (p.uptime_pct ?? 0), 0) / probed.length;
	});

	async function act(run: () => Promise<{ data?: unknown; error?: unknown }>) {
		const { data, error: err } = await guarded(run);
		error = data !== undefined ? '' : message(err);
		await load();
		return data !== undefined;
	}

	const path = () => ({ params: { path: { slug } } });

	async function deploy() {
		await act(() => api.POST('/api/apps/{slug}/deploy', path()));
	}

	async function setEnv(e: SubmitEvent) {
		e.preventDefault();
		const params = { path: { slug, name: envName } };
		if (await act(() => api.PUT('/api/apps/{slug}/env/{name}', { params, body: { value: envValue } }))) {
			envName = '';
			envValue = '';
		}
	}

	async function removeEnv(name: string) {
		await act(() => api.DELETE('/api/apps/{slug}/env/{name}', { params: { path: { slug, name } } }));
	}

	async function saveVolume(e: SubmitEvent) {
		e.preventDefault();
		const size_mib = app?.volume?.size_mib ?? volumeMib;
		await act(() => api.PUT('/api/apps/{slug}/volume', { ...path(), body: { path: volumePath, size_mib } }));
	}

	$effect(() => {
		if (app?.volume) volumePath = app.volume.path;
	});

	async function showLog(id: number) {
		const { data, error: err } = await api.GET('/api/apps/{slug}/deployments/{id}/build-log', {
			params: { path: { slug, id } }
		});
		if (data) buildLog = { id, text: data.log };
		else error = message(err);
	}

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

<h1>{slug}</h1>
{#if error}<p class="error">{error}</p>{/if}

{#if app}
	<p>
		<StatusBadge label={app.live ? 'live' : 'not deployed'} ok={app.live ? true : null} />
		<code>{sourceText(app.source)}</code> on port {app.internal_port}
	</p>
	<p>{#each app.domains as d (d)}<a href={`https://${d}`} rel="noreferrer">{d}</a> {/each}</p>
	<button onclick={deploy}>Deploy</button>

	<h2>Health, last 24 hours</h2>
	{#if health.length}
		<p>Uptime {pct(uptime, 2)} · memory now {bytes(health.at(-1)?.mem_bytes)} · CPU now {pct(health.at(-1)?.cpu_pct, 1)}</p>
		<div class="health">
			<figure><figcaption>CPU % of one core</figcaption><Sparkline label="CPU" values={health.map((p) => p.cpu_pct)} /></figure>
			<figure><figcaption>Memory</figcaption><Sparkline label="Memory" values={health.map((p) => p.mem_bytes)} /></figure>
		</div>
	{:else}
		<p class="muted">No samples yet. They start once the app runs.</p>
	{/if}

	<h2>Volume</h2>
	{#if app.volume}
		<p>
			<code>{app.volume.path}</code>, {bytes(app.volume.size_mib * 1024 * 1024)}
			{#if app.volume.used_bytes !== null && app.volume.used_bytes !== undefined}
				· {bytes(app.volume.used_bytes)} used ({pct(share(app.volume.used_bytes, app.volume.size_mib * 1024 * 1024))})
			{:else if app.volume.mounted === false}
				· <StatusBadge label="not mounted" ok={false} />
			{:else}
				· created on the next deploy
			{/if}
		</p>
	{:else}
		<p class="muted">No volume: everything the app writes is lost when it is redeployed. A volume keeps one directory across deploys.</p>
	{/if}
	<form class="card" onsubmit={saveVolume}>
		<label>Path inside the container <input bind:value={volumePath} required /></label>
		{#if !app.volume}
			<label>Size in MiB <input type="number" bind:value={volumeMib} min="64" max="1048576" required /></label>
		{/if}
		<p class="muted">Applies on the next deploy. The size is the disk quota and cannot be changed later from the panel.</p>
		<button type="submit">{app.volume ? 'Change path' : 'Add volume'}</button>
	</form>

	<h2>Environment</h2>
	<p class="muted">Values are stored encrypted and never shown again. Changes apply on the next deploy.</p>
	<ul>
		{#each app.env as name (name)}
			<li><code>{name}</code> <button onclick={() => removeEnv(name)}>Remove</button></li>
		{/each}
	</ul>
	<form class="card" onsubmit={setEnv}>
		<label>Name <input bind:value={envName} required /></label>
		<label>Value <input type="password" bind:value={envValue} autocomplete="off" required /></label>
		<button type="submit">Save</button>
	</form>

	<h2>Jobs</h2>
	<table>
		<thead><tr><th>Job</th><th>State</th><th>Updated</th><th>Error</th></tr></thead>
		<tbody>
			{#each app.jobs as job (job.id)}
				<tr><td>{job.kind}</td><td>{job.state}</td><td>{when(job.updated_at)}</td><td>{job.last_error ?? ''}</td></tr>
			{/each}
		</tbody>
	</table>

	<h2>Deployments</h2>
	<table>
		<thead><tr><th>#</th><th>State</th><th>Commit</th><th>Image</th><th>Started</th><th>Error</th></tr></thead>
		<tbody>
			{#each app.deployments as d (d.id)}
				<tr>
					<td>{d.id}</td><td>{d.state}</td>
					<td>
						{#if d.source_commit}
							<code title={d.source_commit}>{d.source_commit.slice(0, 12)}</code>
							<button onclick={() => showLog(d.id)}>Build log</button>
						{/if}
					</td>
					<td><code>{d.image_digest ?? ''}</code></td><td>{when(d.created_at)}</td><td>{d.error ?? ''}</td>
				</tr>
			{/each}
		</tbody>
	</table>
	{#if buildLog}
		<h3>Build log of deployment {buildLog.id}</h3>
		<pre class="log">{buildLog.text}</pre>
		<button onclick={() => (buildLog = null)}>Close</button>
	{/if}

	<h2>Danger zone</h2>
	<button onclick={remove}>Delete app</button>
{/if}

<style>
	.health {
		display: grid;
		grid-template-columns: repeat(auto-fit, minmax(14rem, 1fr));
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
</style>
