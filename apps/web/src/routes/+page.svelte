<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import GitAccessFields from '#lib/components/app/GitAccessFields.svelte';
	import LimitFields from '#lib/components/app/LimitFields.svelte';
	import SourceFields from '#lib/components/app/SourceFields.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { api, guarded, when, message, type Schemas } from '#lib/panel.svelte.ts';
	import Plus from '@lucide/svelte/icons/plus';
	import Box from '@lucide/svelte/icons/box';
	import { sourceBody, sourceForm, splitDomains, tokenBody, tokenForm } from '#lib/source.ts';
	import { toasts } from '#lib/toast.svelte.ts';
	import { page } from '$app/state';

	let creating = $state(false);
	let busy = $state(false);
	let customLimits = $state(false);
	let limits = $state({ cpu_millis: 1000, memory_mib: 512, pids: 256 });
	let loadError = $state('');
	let loaded = $state(false);
	$effect(() => {
		if (page.url.searchParams.get('new') === '1') creating = true;
	});
	let apps = $state<Schemas['AppView'][]>([]);
	let slug = $state('');
	let source = $state(sourceForm());
	let isPrivate = $state(false);
	let access = $state(tokenForm());
	let domains = $state('');
	let withVolume = $state(false);
	let volumePath = $state('/data');
	let volumeMib = $state(1024);
	let error = $state('');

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
		error = '';
		access = tokenForm();
		if (page.url.searchParams.has('new')) void goto(resolve('/'), { replaceState: true });
	}

	async function create(e: SubmitEvent) {
		e.preventDefault();
		const body = {
			slug,
			...sourceBody(source),
			domains: splitDomains(domains),
			limits: customLimits ? limits : null,
			volume: withVolume ? { path: volumePath, size_mib: volumeMib } : null,
			git_access: isPrivate && source.kind !== 'oci_image' ? tokenBody(access) : null
		};
		busy = true;
		const { data, error: err } = await guarded(() => api.POST('/api/apps', { body }));
		busy = false;
		if (!data) return (error = message(err));
		creating = false;
		access = tokenForm();
		toasts.success(`${data.slug} created. Deploy it to go live.`);
		await goto(resolve('/apps/[slug]', { slug: data.slug }));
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
		<form class="stack" onsubmit={create}>
			<label>Name (lowercase, digits, dashes) <input bind:value={slug} required /></label>
			<SourceFields bind:form={source} />
			{#if source.kind !== 'oci_image'}
				<label><input type="checkbox" bind:checked={isPrivate} /> The repository is private</label>
				{#if isPrivate}<GitAccessFields bind:form={access} />{/if}
			{/if}
			<label>
				Domains (comma separated) <input bind:value={domains} placeholder="app.example.com" required />
			</label>
			<label><input type="checkbox" bind:checked={customLimits} /> Custom resource limits</label>
			{#if customLimits}
				<LimitFields bind:limits />
			{/if}
			<label><input type="checkbox" bind:checked={withVolume} /> Keep data in a volume</label>
			{#if withVolume}
				<label>
					Path inside the container <input bind:value={volumePath} placeholder="/data" required />
				</label>
				<label>
					Size in MiB <input type="number" bind:value={volumeMib} min="64" max="1048576" required />
				</label>
				<p class="muted">
					The size is the app's disk quota and cannot be changed later from the panel. The data stays on the
					server if the app is deleted.
				</p>
			{/if}
			{#if error}<p class="error" role="alert">{error}</p>{/if}
			<div class="modal-actions">
				<button type="button" onclick={close}>Cancel</button>
				<button type="submit" disabled={busy}>{busy ? 'Creating…' : 'Create'}</button>
			</div>
		</form>
	</Modal>
{/if}
