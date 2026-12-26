<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import Paged from '#lib/components/Paged.svelte';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { toasts } from '#lib/toast.svelte.ts';

	// The files of apps in the bucket, and putting them back.
	let { blocked, onchange }: { blocked: boolean; onchange: () => Promise<void> } = $props();

	type Snapshot = Schemas['VolumeSnapshotView'];
	let snapshots = $state<Snapshot[] | null>(null);
	let app = $state('');
	let chosen = $state<Snapshot | null>(null);
	let deleteFirst = $state(false);
	let busy = $state(false);
	let job = $state<Schemas['JobView'] | null>(null);

	const apps = $derived([...new Set((snapshots ?? []).map((s) => s.app))].sort());
	const visible = $derived((snapshots ?? []).filter((s) => !app || s.app === app));
	const time = (s: Snapshot) => new Date(s.time).toLocaleString();

	async function load() {
		busy = true;
		const result = await perform(() => api.GET('/api/backups/volumes'));
		busy = false;
		snapshots = result?.data ?? snapshots;
		if (!apps.includes(app)) app = '';
	}

	function choose(s: Snapshot) {
		deleteFirst = false;
		chosen = s;
	}

	async function restore(e: SubmitEvent) {
		e.preventDefault();
		if (!chosen) return;
		const { app: slug, id: snapshot } = chosen;
		busy = true;
		const result = await perform(
			() =>
				api.POST('/api/apps/{slug}/volume/restore', {
					params: { path: { slug } },
					body: { snapshot, delete_first: deleteFirst }
				}),
			`Restoring the files of ${slug}.`
		);
		busy = false;
		if (!result?.data) return;
		chosen = null;
		job = result.data;
		await onchange();
	}

	// Follow the restore to its end.
	const restoring = $derived(job?.state === 'queued' || job?.state === 'running');
	$effect(() => {
		if (!restoring || !job) return;
		const { id, app: slug } = job;
		const timer = setInterval(async () => {
			const { data } = await api.GET('/api/jobs/{id}', { params: { path: { id } } });
			if (!data || data.state === job?.state) return;
			job = data;
			if (data.state === 'succeeded') toasts.success(`The files of ${slug} are back.`);
			if (data.state === 'failed') toasts.error(`${slug}: ${data.last_error ?? 'the restore failed'}`);
			await onchange();
		}, 3000);
		return () => clearInterval(timer);
	});
</script>

<div class="row">
	<h2>App files in the bucket</h2>
	<button class="justify-self-start" onclick={load} disabled={busy}>List app files</button>
</div>
{#if restoring}<p class="muted" role="status">Restoring the files of {job?.app}…</p>{/if}
{#if snapshots}
	{#if snapshots.length === 0}
		<p class="muted">None yet. They come with the next backup, for every app with a volume.</p>
	{:else}
		{#if apps.length > 1}
			<label class="max-w-xs">
				App
				<select bind:value={app}>
					<option value="">All apps</option>
					{#each apps as a (a)}<option value={a}>{a}</option>{/each}
				</select>
			</label>
		{/if}
		<div class="sheet">
			<Paged items={visible} label="App file backups" reset={app}>
				{#snippet children(rows)}
					<table class="responsive">
						<thead><tr><th>App</th><th>Time</th><th>Snapshot</th><th></th></tr></thead>
						<tbody>
							{#each rows as s (s.id)}
								<tr>
									<td data-label="App">{s.app}</td>
									<td data-label="Time">{time(s)}</td>
									<td data-label="Snapshot"><code>{s.id.slice(0, 8)}</code></td>
									<td>
										{#if s.restorable}
											<button onclick={() => choose(s)} disabled={busy || blocked || restoring}>
												Restore<span class="sr-only"> the files of {s.app} from {time(s)}</span>
											</button>
										{:else}
											<span class="muted">Needs an app “{s.app}” with a volume</span>
										{/if}
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				{/snippet}
			</Paged>
		</div>
	{/if}
{/if}

{#if chosen}
	<Modal title={`Restore the files of ${chosen.app}`} onclose={() => (chosen = null)}>
		<form class="stack" onsubmit={restore}>
			<p>
				The app stops, its volume gets the files from <strong>{time(chosen)}</strong>, and the app starts
				again if it runs now. Everything it wrote to the volume since then is lost. Its database is not
				touched.
			</p>
			<label>
				<input type="checkbox" bind:checked={deleteFirst} aria-describedby="delete-first-hint" />
				Delete the current files first
			</label>
			<p class="muted" id="delete-first-hint">
				Only needed when the volume has no room for both. Normally the current files stay until the backup is
				completely downloaded. With this, a restore that fails leaves an empty volume.
			</p>
			<div class="actions">
				<button type="button" onclick={() => (chosen = null)}>Cancel</button>
				<button type="submit" class="danger" disabled={busy}>Restore files</button>
			</div>
		</form>
	</Modal>
{/if}
