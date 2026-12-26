<script lang="ts">
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	// Makes the volume of an app, or of its database, larger.
	let {
		app,
		sizeMib,
		database = false,
		onchange
	}: { app: Schemas['AppDetail']; sizeMib: number; database?: boolean; onchange: () => Promise<void> } = $props();
	const MAX_MIB = 1048576;

	// The page reloads the app every few seconds. Only another size may
	// replace what is typed here, so this must not depend on `sizeMib` itself.
	const have = $derived(sizeMib);
	let size = $derived(Math.min(have * 2, MAX_MIB));
	let busy = $state(false);

	/** The newest growth of any volume of this app. */
	const job = $derived(app.jobs.find((j) => j.kind === 'grow_volume'));
	const running = $derived(job?.state === 'queued' || job?.state === 'running');

	async function grow(e: SubmitEvent) {
		e.preventDefault();
		const params = { path: { slug: app.slug } };
		const body = { size_mib: size };
		busy = true;
		const queued = await perform(
			() =>
				database
					? api.POST('/api/apps/{slug}/database/grow', { params, body })
					: api.POST('/api/apps/{slug}/volume/grow', { params, body }),
			'Making the volume larger.'
		);
		if (queued) await onchange();
		busy = false;
	}
</script>

{#if sizeMib < MAX_MIB}
	<form class="stack" onsubmit={grow}>
		<label>
			New size in MiB
			<input type="number" bind:value={size} min={sizeMib + 1} max={MAX_MIB} required />
		</label>
		<p class="muted">
			It has {sizeMib} MiB now. {database ? 'The database' : 'The app'} keeps running, and the disk space is reserved
			right away. A volume cannot be made smaller again.
		</p>
		{#if job?.state === 'failed'}
			<p class="error" role="alert">The last time it did not work: {job.last_error}</p>
		{/if}
		<button type="submit" disabled={busy || running}>{running ? 'Working…' : 'Make larger'}</button>
	</form>
{:else}
	<p class="muted">It has the largest size a volume can have.</p>
{/if}
