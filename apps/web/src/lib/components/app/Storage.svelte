<script lang="ts">
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { bytes, pct, share } from '#lib/format.ts';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let {
		slug,
		volume,
		fixed = false,
		onchange
	}: {
		slug: string;
		volume?: Schemas['VolumeView'] | null;
		/** A template decides where its volume goes. */
		fixed?: boolean;
		onchange: () => Promise<void>;
	} = $props();
	let volumePath = $state('/data');
	let volumeMib = $state(1024);
	let busy = $state(false);
	const savedPath = $derived(volume?.path ?? '/data');

	$effect(() => {
		volumePath = savedPath;
	});

	async function save(e: SubmitEvent) {
		e.preventDefault();
		const body = { path: volumePath, size_mib: volume?.size_mib ?? volumeMib };
		busy = true;
		const saved = await perform(
			() => api.PUT('/api/apps/{slug}/volume', { params: { path: { slug } }, body }),
			'Volume saved. Deploy to apply changes.'
		);
		if (saved) await onchange();
		busy = false;
	}
</script>

<section class="card max-w-xl">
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
				Applies on the next deploy. The size is the disk quota and cannot be changed later from the panel.
			</p>
			<button type="submit" disabled={busy}>{volume ? 'Change path' : 'Add volume'}</button>
		</form>
	{/if}
</section>
