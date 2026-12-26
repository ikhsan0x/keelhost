<script lang="ts">
	import GitAccessFields from '#lib/components/app/GitAccessFields.svelte';
	import LimitFields from '#lib/components/app/LimitFields.svelte';
	import SourceFields from '#lib/components/app/SourceFields.svelte';
	import { api, guarded, message } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { ENGINES, type Engine } from '#lib/services.ts';
	import { sourceBody, sourceForm, splitDomains, tokenBody, tokenForm } from '#lib/source.ts';

	let { oncreated, oncancel }: { oncreated: (slug: string, done: string) => void; oncancel: () => void } = $props();
	let busy = $state(false);
	let error = $state('');
	let slug = $state('');
	let source = $state(sourceForm());
	let isPrivate = $state(false);
	let access = $state(tokenForm());
	let domains = $state('');
	let customLimits = $state(false);
	let limits = $state({ cpu_millis: 1000, memory_mib: 512, pids: 256 });
	let withVolume = $state(false);
	let volumePath = $state('/data');
	let volumeMib = $state(1024);
	let engine = $state<Engine | ''>('');
	let databaseMib = $state(1024);
	let withRedis = $state(false);

	/** Adds what was picked besides the app. The Database tab can do the same later. */
	async function addServices(app: string): Promise<boolean> {
		// A static site has no code that could use them.
		if (source.kind === 'static_site') return true;
		const params = { path: { slug: app } };
		if (engine) {
			const body = { engine, size_mib: databaseMib, memory_mib: 256 };
			if (!(await perform(() => api.PUT('/api/apps/{slug}/database', { params, body })))) return false;
		}
		if (!withRedis) return true;
		return !!(await perform(() => api.PUT('/api/apps/{slug}/cache', { params, body: { memory_mib: 64 } })));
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
		if (!data) {
			busy = false;
			return (error = message(err));
		}
		access = tokenForm();
		const complete = await addServices(data.slug);
		oncreated(
			data.slug,
			complete
				? `${data.slug} created. Deploy it to go live.`
				: `${data.slug} created without everything you picked. Add the rest in its Database tab.`
		);
	}
</script>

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
	{#if source.kind !== 'static_site'}
		<label>
			Database <select bind:value={engine}>
				<option value="">None</option>
				{#each Object.entries(ENGINES) as [id, e] (id)}<option value={id}>{e.title}</option>{/each}
			</select>
		</label>
		{#if engine}
			<label>
				Database size in MiB <input type="number" bind:value={databaseMib} min="512" max="1048576" required />
			</label>
			<p class="muted">
				Only this app can reach it, through <code>DATABASE_URL</code>. You can make it larger later, not smaller.
			</p>
		{/if}
		<label><input type="checkbox" bind:checked={withRedis} /> Add Redis (a cache in memory)</label>
	{/if}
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
			The size is the app's disk quota. You can make it larger later, not smaller. The data stays on the server if
			the app is deleted.
		</p>
	{/if}
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	<div class="modal-actions">
		<button type="button" onclick={oncancel}>Cancel</button>
		<button type="submit" disabled={busy}>{busy ? 'Creating…' : 'Create'}</button>
	</div>
</form>
