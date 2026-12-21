<script lang="ts">
	import { tick } from 'svelte';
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

	/** Local time of day; the full time is in the tooltip. */
	function clock(at: string): string {
		const time = new Date(at);
		return Number.isNaN(time.getTime()) ? '' : time.toLocaleTimeString([], { hour12: false });
	}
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
			<!-- A scrolling region must be reachable by keyboard. -->
			<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
			<div
				bind:this={box}
				class="relative overflow-auto max-h-[32rem] rounded-xl bg-black/20 p-4 font-mono text-xs leading-5"
				role="region"
				aria-label="App output"
				tabindex="0"
			>
				{#each logs.lines as line}
					<div class="flex gap-3" class:text-red-300={line.stderr}>
						<time class="shrink-0 opacity-60" datetime={line.at || undefined} title={line.at}>
							{clock(line.at)}
						</time>
						<span class="whitespace-pre-wrap break-all">
							{#if line.stderr}<span class="sr-only">error output: </span>{/if}{line.text}
						</span>
					</div>
				{:else}<p>The app has not written anything yet.</p>{/each}
			</div>
			<p class="mt-3 text-xs opacity-75">
				Deployment #{logs.deployment}. Error output is red. Values of environment variables are shown as [NAME].
			</p>
		{:else if !error}<p role="status">Loading output…</p>{/if}
	{/if}
</section>
