<script lang="ts">
	import { getHealth, type Health } from '#lib/api/client.ts';
	import StatusBadge from '#lib/components/StatusBadge.svelte';

	let health = $state<Health | null>(null);
	let failed = $state(false);

	$effect(() => {
		getHealth()
			.then((h) => (health = h))
			.catch(() => (failed = true));
	});
</script>

<svelte:head><title>Keelhost</title></svelte:head>

<main>
	<h1>Keelhost</h1>
	<p>Panel hosting ringan untuk VPS kecil.</p>
	{#if health}
		<StatusBadge label={`panel ${health.version}: ${health.status}`} ok={true} />
	{:else if failed}
		<StatusBadge label="panel tidak terjangkau" ok={false} />
	{:else}
		<StatusBadge label="memeriksa panel…" ok={null} />
	{/if}
</main>

<style>
	main {
		max-width: 40rem;
		margin: 4rem auto;
		font-family: system-ui, sans-serif;
	}
</style>
