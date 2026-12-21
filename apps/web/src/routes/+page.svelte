<script lang="ts">
	import { goto } from '$app/navigation';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { api, guarded, when, message, type Schemas } from '#lib/panel.svelte.ts';
	import Plus from '@lucide/svelte/icons/plus';
	import Box from '@lucide/svelte/icons/box';
	import X from '@lucide/svelte/icons/x';
	import { page } from '$app/state';

	let dialog = $state<HTMLDialogElement>();
	let limits = $state(false);
	let cpu = $state(1000),
		memory = $state(512),
		pids = $state(256);
	let loadError = $state('');
	let loaded = $state(false);
	$effect(() => {
		if (page.url.searchParams.get('new') === '1') dialog?.showModal();
	});
	let apps = $state<Schemas['AppView'][]>([]);
	let slug = $state('');
	let kind = $state<'oci_image' | 'git_dockerfile' | 'static_site'>('oci_image');
	let image = $state('');
	let url = $state('');
	let branch = $state('main');
	let dockerfile = $state('Dockerfile');
	let port = $state(8080);
	let domains = $state('');
	let withVolume = $state(false);
	let volumePath = $state('/data');
	let volumeMib = $state(1024);
	let error = $state('');

	async function load() {
		const { data } = await api.GET('/api/apps');
		apps = data ?? [];
		loaded = true;
		loadError = data ? '' : 'Could not load applications.';
	}

	$effect(() => {
		void load();
	});

	async function create(e: SubmitEvent) {
		e.preventDefault();
		const source: Schemas['SourceBody'] =
			kind === 'oci_image'
				? { kind, image }
				: kind === 'git_dockerfile'
					? { kind, url, branch, dockerfile }
					: { kind, url, branch };
		const body = {
			slug,
			source,
			internal_port: kind === 'static_site' ? null : port,
			domains: domains.split(/[\s,]+/).filter(Boolean),
			limits: limits ? { cpu_millis: cpu, memory_mib: memory, pids } : null,
			volume: withVolume ? { path: volumePath, size_mib: volumeMib } : null
		};
		const { data, error: err } = await guarded(() => api.POST('/api/apps', { body }));
		if (!data) return (error = message(err));
		await goto(`/apps/${data.slug}`);
	}
</script>

<svelte:head><title>Apps · Keelhost</title></svelte:head>

<div class="row">
	<h1>Apps</h1>
	<button class="primary" onclick={() => dialog?.showModal()}><Plus size={16} />New app</button>
</div>
<p class="muted">Manage applications, domains and deployments.</p>
{#if apps.length}
	<div class="sheet">
		<table class="responsive">
			<thead><tr><th>App</th><th>Domains</th><th>Last deployment</th><th>Status</th></tr></thead>
			<tbody>
				{#each apps as app (app.slug)}
					<tr>
						<td data-label="App">
							<a href={`/apps/${app.slug}`} class="inline-flex gap-2 items-center">
								<span class="chip"><Box size={17} /></span>{app.slug}
							</a>
						</td>
						<td data-label="Domains">{app.domains.join(', ')}</td><td data-label="Last deployment">
							{when(app.live?.created_at) || '–'}
						</td>
						<td data-label="Status">
							<StatusBadge label={app.live ? 'live' : 'not deployed'} ok={app.live ? true : null} />
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{:else if !loaded}<div class="placeholder"></div>{:else}<p class="card muted">
		{loadError || 'No apps yet.'}
	</p>
{/if}

<dialog
	bind:this={dialog}
	aria-label="New app"
	onclose={() => {
		if (page.url.pathname === '/' && page.url.searchParams.has('new')) void goto('/');
	}}
>
	<div class="row mb-5">
		<h2>New app</h2>
		<button class="plain" aria-label="Close" onclick={() => dialog?.close()}><X size={18} /></button>
	</div>
	<form class="card" onsubmit={create}>
		<label>Name (lowercase, digits, dashes) <input bind:value={slug} required /></label>
		<fieldset>
			<legend>Source</legend>
			<label><input type="radio" bind:group={kind} value="oci_image" /> Container image</label>
			<label>
				<input type="radio" bind:group={kind} value="git_dockerfile" /> Git repository with a Dockerfile
			</label>
			<label><input type="radio" bind:group={kind} value="static_site" /> Static site from Git</label>
		</fieldset>
		{#if kind === 'oci_image'}
			<label>Container image <input bind:value={image} placeholder="ghcr.io/acme/web:1.0" required /></label>
		{:else}
			<label>
				Public Git URL (https) <input
					bind:value={url}
					placeholder="https://github.com/acme/web.git"
					required
				/>
			</label>
			<label>Branch <input bind:value={branch} required /></label>
			{#if kind === 'git_dockerfile'}
				<label>Dockerfile path <input bind:value={dockerfile} required /></label>
			{:else}
				<p class="muted">
					Every file in the branch is served as is, except dotfiles other than <code>.well-known</code>.
					Nothing is built.
				</p>
			{/if}
		{/if}
		{#if kind !== 'static_site'}
			<label>
				Port the app listens on <input type="number" bind:value={port} min="1" max="65535" required />
			</label>
		{/if}
		<label>
			Domains (comma separated) <input bind:value={domains} placeholder="app.example.com" required />
		</label>
		<label><input type="checkbox" bind:checked={limits} /> Custom resource limits</label>
		{#if limits}
			<label>CPU (millicores)<input required type="number" min="100" max="8000" bind:value={cpu} /></label>
			<label>Memory (MiB)<input required type="number" min="64" max="16384" bind:value={memory} /></label>
			<label>Processes<input required type="number" min="32" max="4096" bind:value={pids} /></label>
		{/if}
		<label><input type="checkbox" bind:checked={withVolume} /> Keep data in a volume</label>
		{#if withVolume}
			<label>Path inside the container <input bind:value={volumePath} placeholder="/data" required /></label>
			<label>
				Size in MiB <input type="number" bind:value={volumeMib} min="64" max="1048576" required />
			</label>
			<p class="muted">
				The size is the app's disk quota and cannot be changed later from the panel. The data stays on the
				server if the app is deleted.
			</p>
		{/if}
		{#if error}<p class="error">{error}</p>{/if}
		<button type="submit">Create</button>
	</form>
</dialog>
