<script lang="ts">
	import { tick } from 'svelte';
	import LogLines from '#lib/components/app/LogLines.svelte';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';

	let { slug, live, stopped }: { slug: string; live: boolean; stopped: boolean } = $props();
	const REFRESH_MS = 3000;
	const COUNTS = [100, 200, 500];
	let count = $state(200);
	let follow = $state(true);
	let logs = $state<Schemas['RuntimeLogs'] | null>(null);
	let error = $state('');
	let box = $state<HTMLElement>();

	$effect(() => {
		if (!live) return;
		const query = { lines: count };
		const path = { slug };
		const again = follow;
		let cancelled = false;
		let timer: ReturnType<typeof setTimeout>;
		async function load() {
			const { data, error: err } = await api.GET('/api/apps/{slug}/logs', { params: { path, query } });
			if (cancelled) return;
			// Stay at the newest line, unless the reader scrolled up.
			const atEnd = !box || box.scrollHeight - box.scrollTop - box.clientHeight < 40;
			error = data ? '' : message(err);
			if (data) logs = data;
			if (again) timer = setTimeout(load, REFRESH_MS);
			await tick();
			if (atEnd && box) box.scrollTop = box.scrollHeight;
		}
		void load();
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	});
</script>

<section class="card bg-forest text-white">
	<div class="row">
		<h2>App output</h2>
		{#if live}
			<div class="flex flex-wrap items-center gap-4">
				<label class="inline-flex items-center gap-2">
					<input type="checkbox" bind:checked={follow} /> Refresh every 3 s
				</label>
				<label class="inline-flex items-center gap-2">
					Lines<select class="text-ink" bind:value={count}>
						{#each COUNTS as n}<option value={n}>{n}</option>{/each}
					</select>
				</label>
			</div>
		{/if}
	</div>
	{#if !live}<p>Nothing is deployed yet. Output appears here once the app runs.</p>
	{:else}
		{#if stopped}<p class="mb-2">The app is stopped. This is what it wrote before.</p>{/if}
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		{#if logs?.truncated}<p class="mb-2 text-xs">Only the newest lines fit. Older ones are left out.</p>{/if}
		{#if logs}
			<LogLines bind:box lines={logs.lines} label="App output" empty="The app has not written anything yet." />
			<p class="mt-3 text-xs opacity-75">
				Deployment #{logs.deployment}. Error output is red. Values of environment variables are shown as [NAME].
			</p>
		{:else if !error}<p role="status">Loading output…</p>{/if}
	{/if}
</section>
