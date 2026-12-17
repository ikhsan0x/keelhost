<script lang="ts">
	import { goto } from '$app/navigation';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { api, guarded, message, type Schemas } from '#lib/panel.svelte.ts';

	let apps = $state<Schemas['AppView'][]>([]);
	let slug = $state('');
	let image = $state('');
	let port = $state(8080);
	let domains = $state('');
	let error = $state('');

	async function load() {
		const { data } = await api.GET('/api/apps');
		apps = data ?? [];
	}

	$effect(() => {
		void load();
	});

	async function create(e: SubmitEvent) {
		e.preventDefault();
		const body = {
			slug,
			image,
			internal_port: port,
			domains: domains.split(/[\s,]+/).filter(Boolean)
		};
		const { data, error: err } = await guarded(() => api.POST('/api/apps', { body }));
		if (!data) return (error = message(err));
		await goto(`/apps/${data.slug}`);
	}
</script>

<svelte:head><title>Apps · Keelhost</title></svelte:head>

<h1>Apps</h1>
{#if apps.length}
	<table>
		<thead><tr><th>App</th><th>Domains</th><th>Status</th></tr></thead>
		<tbody>
			{#each apps as app (app.slug)}
				<tr>
					<td><a href={`/apps/${app.slug}`}>{app.slug}</a></td>
					<td>{app.domains.join(', ')}</td>
					<td><StatusBadge label={app.live ? 'live' : 'not deployed'} ok={app.live ? true : null} /></td>
				</tr>
			{/each}
		</tbody>
	</table>
{:else}
	<p class="muted">No apps yet.</p>
{/if}

<h2>New app</h2>
<form class="card" onsubmit={create}>
	<label>Name (lowercase, digits, dashes) <input bind:value={slug} required /></label>
	<label>Container image <input bind:value={image} placeholder="ghcr.io/acme/web:1.0" required /></label>
	<label>Port the app listens on <input type="number" bind:value={port} min="1" max="65535" required /></label>
	<label>Domains (comma separated) <input bind:value={domains} placeholder="app.example.com" required /></label>
	{#if error}<p class="error">{error}</p>{/if}
	<button type="submit">Create</button>
</form>
