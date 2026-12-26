<script lang="ts">
	import GrowVolume from '#lib/components/app/GrowVolume.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { bytes, pct, share } from '#lib/format.ts';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let { app, onchange }: { app: Schemas['AppDetail']; onchange: () => Promise<void> } = $props();
	const volume = $derived(app.volume);
	const path = $derived({ params: { path: { slug: app.slug } } });
	/** A template decides where its volume goes, and needs it. */
	const fixed = $derived(app.source.kind === 'template');
	let volumePath = $state('/data');
	let volumeMib = $state(1024);
	let busy = $state(false);
	const savedPath = $derived(volume?.path ?? '/data');

	$effect(() => {
		volumePath = savedPath;
	});

	async function change(run: () => Promise<unknown>) {
		busy = true;
		if (await run()) await onchange();
		busy = false;
	}

	function save(e: SubmitEvent) {
		e.preventDefault();
		const body = { path: volumePath, size_mib: volume?.size_mib ?? volumeMib };
		return change(() =>
			perform(
				() => api.PUT('/api/apps/{slug}/volume', { ...path, body }),
				'Volume saved. Deploy to apply changes.'
			)
		);
	}

	async function detach() {
		const ok = await confirmAction({
			title: 'Remove the volume from the app?',
			body:
				`From the next deploy on, ${app.slug} runs without its files. The volume and everything in it stay ` +
				'on the server until you delete it on the Storage page.',
			action: 'Remove from app',
			danger: true
		});
		if (!ok) return;
		await change(() =>
			perform(
				() => api.DELETE('/api/apps/{slug}/volume', path),
				'Volume removed from the app. Deploy to apply changes.'
			)
		);
	}
</script>

<div class="grid gap-4 max-w-xl">
	<section class="card">
		<h2>Volume</h2>
		{#if volume}
			<p>
				<code>{volume.path}</code>, {bytes(volume.size_mib * 1024 * 1024)}
				{#if volume.used_bytes !== null && volume.used_bytes !== undefined}
					· {bytes(volume.used_bytes)} used ({pct(
						share(volume.used_bytes, volume.size_mib * 1024 * 1024)
					)})
				{:else if volume.mounted === false}
					· <StatusBadge label="not mounted" ok={false} />
				{:else}
					· created on the next deploy
				{/if}
			</p>
		{:else}
			<p class="muted">
				No volume: everything the app writes is lost when it is redeployed. A volume keeps one directory
				across deploys.
			</p>
		{/if}
		{#if !fixed}
		<form class="card" onsubmit={save}>
			<label>Path inside the container <input bind:value={volumePath} required /></label>
			{#if !volume}
				<label>
					Size in MiB <input type="number" bind:value={volumeMib} min="64" max="1048576" required />
				</label>
			{/if}
			<p class="muted">
				Applies on the next deploy.
				{#if !volume}The size is the disk quota. You can make it larger later, not smaller.{/if}
			</p>
			<button type="submit" disabled={busy}>{volume ? 'Change path' : 'Add volume'}</button>
		</form>
		{/if}
	</section>
	{#if volume}
		<section class="card">
			<h2>Size</h2>
			<GrowVolume {app} sizeMib={volume.size_mib} {onchange} />
		</section>
		{#if !fixed}
		<section class="card">
			<h2>Remove</h2>
			<p class="muted my-3">The app runs without the volume after the next deploy. Its data is kept.</p>
			<button class="danger" disabled={busy} onclick={detach}>Remove from app</button>
		</section>
		{/if}
	{/if}
</div>
