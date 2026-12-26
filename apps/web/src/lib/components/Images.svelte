<script lang="ts">
	import { bytes } from '#lib/format.ts';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { toasts } from '#lib/toast.svelte.ts';

	// The container images on the server, and removing the old ones.
	let images = $state<Schemas['ImagesView'] | null>(null);
	let error = $state('');
	let keep = $state(5);
	let busy = $state(false);
	let job = $state<Schemas['JobView'] | null>(null);

	async function load() {
		const { data, error: err } = await api.GET('/api/images');
		if (data) {
			images = data;
			keep = data.keep_versions;
		}
		error = data ? '' : message(err);
	}

	$effect(() => {
		void load();
	});

	async function save(e: SubmitEvent) {
		e.preventDefault();
		const body = { keep_versions: keep };
		busy = true;
		const saved = await perform(() => api.PUT('/api/images/settings', { body }), 'Saved.');
		if (saved) await load();
		busy = false;
	}

	async function clean() {
		const versions = images?.keep_versions ?? keep;
		const ok = await confirmAction({
			title: 'Remove old images?',
			body:
				`Every app keeps its running version and up to ${versions} earlier ones. ` +
				'You can no longer roll back to versions before those if they were built on this server.',
			action: 'Remove old images'
		});
		if (!ok) return;
		busy = true;
		job = (await perform(() => api.POST('/api/images/clean'), 'Removing old images.'))?.data ?? null;
		busy = false;
	}

	// Docker cannot tell in advance what the images of apps built here take.
	const removable = $derived.by(() => {
		if (!images?.removable) return 'None';
		return images.removable_bytes ? `${images.removable} (at least ${bytes(images.removable_bytes)})` : `${images.removable}`;
	});

	// Follow the cleanup to its end.
	const cleaning = $derived(job?.state === 'queued' || job?.state === 'running');
	$effect(() => {
		if (!cleaning || !job) return;
		const { id } = job;
		const timer = setInterval(async () => {
			const { data } = await api.GET('/api/jobs/{id}', { params: { path: { id } } });
			if (!data || data.state === job?.state) return;
			job = data;
			if (data.state === 'succeeded') toasts.success('Old images are gone.');
			if (data.state === 'failed') toasts.error(data.last_error ?? 'The cleanup failed.');
			await load();
		}, 2000);
		return () => clearInterval(timer);
	});
</script>

<h2>Images</h2>
<p class="muted">
	Each deploy leaves an image that you can roll back to. After every deploy, the panel removes the ones that no app
	needs any more. Images that a container uses always stay.
</p>
{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if images}
	<div class="split">
		<section class="card">
			<h3>On this server</h3>
			{#each [['Images', String(images.count)], ['Disk space', bytes(images.total_bytes)], ['Not needed any more', removable]] as pair}
				<div class="row border-t border-line mt-3 pt-3 text-xs">
					<span class="text-muted">{pair[0]}</span><strong>{pair[1]}</strong>
				</div>
			{/each}
			<div class="mt-4">
				<button onclick={clean} disabled={busy || cleaning || !images.removable}>
					{cleaning ? 'Removing…' : 'Remove old images'}
				</button>
			</div>
		</section>
		<section class="card">
			<h3>Rollback</h3>
			<form class="stack mt-3" onsubmit={save}>
				<label>
					Earlier versions to keep for each app
					<input type="number" bind:value={keep} min="1" max="50" required />
				</label>
				<p class="muted">More versions need more disk space. Versions with the same image count once.</p>
				<button type="submit" disabled={busy || keep === images.keep_versions}>Save</button>
			</form>
		</section>
	</div>
{:else if !error}<div class="placeholder" role="status">Counting images…</div>{/if}
