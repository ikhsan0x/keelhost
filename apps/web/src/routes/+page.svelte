<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import NewApp from '#lib/components/app/NewApp.svelte';
	import NewWordpress from '#lib/components/app/NewWordpress.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';
	import Plus from '@lucide/svelte/icons/plus';
	import Box from '@lucide/svelte/icons/box';
	import { toasts } from '#lib/toast.svelte.ts';
	import { page } from '$app/state';

	let creating = $state(false);
	const KINDS = [
		{ id: 'own', name: 'Your own app' },
		{ id: 'wordpress', name: 'WordPress' }
	];
	let kind = $state('own');
	let loadError = $state('');
	let loaded = $state(false);
	$effect(() => {
		if (page.url.searchParams.get('new') === '1') creating = true;
	});
	let apps = $state<Schemas['AppView'][]>([]);

	async function load() {
		const { data } = await api.GET('/api/apps');
		if (data) apps = data;
		loaded = true;
		loadError = data ? '' : 'Could not load applications.';
	}

	$effect(() => {
		void load();
		// Deletions and first deploys finish in the background.
		const timer = setInterval(() => void load(), 5000);
		return () => clearInterval(timer);
	});

	function close() {
		creating = false;
		if (page.url.searchParams.has('new')) void goto(resolve('/'), { replaceState: true });
	}

	async function oncreated(slug: string, done: string) {
		creating = false;
		toasts.success(done);
		await goto(resolve('/apps/[slug]', { slug }));
	}
</script>

<svelte:head><title>Apps · Keelhost</title></svelte:head>

<div class="row">
	<h1>Apps</h1>
	<button class="primary" onclick={() => (creating = true)}><Plus size={16} />New app</button>
</div>
<p class="muted">Manage applications, domains and deployments.</p>
{#if apps.length}
	<div class="sheet">
		<Paged items={apps} label="Apps">
			{#snippet children(rows)}
				<table class="responsive">
					<thead><tr><th>App</th><th>Domains</th><th>Last deployment</th><th>Status</th></tr></thead>
					<tbody>
						{#each rows as app (app.slug)}
							<tr>
								<td data-label="App">
									<a
										href={resolve('/apps/[slug]', { slug: app.slug })}
										class="inline-flex gap-2 items-center"
									>
										<span class="chip"><Box size={17} /></span>{app.slug}
									</a>
								</td>
								<td data-label="Domains">{app.domains.join(', ')}</td><td data-label="Last deployment">
									{when(app.live?.created_at) || '–'}
								</td>
								<td data-label="Status">
									<StatusBadge
										label={app.stopped ? 'stopped' : app.live ? 'live' : 'not deployed'}
										ok={app.live && !app.stopped ? true : null}
									/>
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/snippet}
		</Paged>
	</div>
{:else if !loaded}<div class="placeholder"></div>{:else}<p class="card muted">
		{loadError || 'No apps yet.'}
	</p>
{/if}

{#if creating}
	<Modal title="New app" onclose={close}>
		<div class="range mb-4">
			{#each KINDS as { id, name } (id)}
				<button
					type="button"
					class="flex-1"
					class:active={kind === id}
					aria-pressed={kind === id}
					onclick={() => (kind = id)}
				>
					{name}
				</button>
			{/each}
		</div>
		{#if kind === 'wordpress'}<NewWordpress {oncreated} oncancel={close} />
		{:else}<NewApp {oncreated} oncancel={close} />{/if}
	</Modal>
{/if}
