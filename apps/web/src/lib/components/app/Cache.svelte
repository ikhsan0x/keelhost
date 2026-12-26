<script lang="ts">
	import ServiceVariables from '#lib/components/app/ServiceVariables.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { REDIS_VARIABLES, serviceJobs, serviceStatus } from '#lib/services.ts';
	import { untrack } from 'svelte';

	let { app, onchange }: { app: Schemas['AppDetail']; onchange: () => Promise<void> } = $props();

	const cache = $derived(app.cache);
	const path = $derived({ params: { path: { slug: app.slug } } });
	const work = $derived(serviceJobs(app.jobs, 'cache'));
	const status = $derived(serviceStatus(cache, !!work.job));
	// The page polls while a job runs; that must not overwrite what is typed.
	let memory = $state(untrack(() => app.cache?.memory_mib ?? 64));
	let busy = $state(false);

	async function change(run: () => Promise<unknown>) {
		busy = true;
		if (await run()) await onchange();
		busy = false;
	}

	async function save(e: SubmitEvent) {
		e.preventDefault();
		if (cache) {
			const ok = await confirmAction({
				title: 'Restart Redis?',
				body:
					`It starts again empty, with this memory limit and the newest Redis 8. ` +
					`What ${app.slug} stored in it is lost, such as queued jobs or logged-in visitors.`,
				action: 'Save and restart'
			});
			if (!ok) return;
		}
		const body = { memory_mib: memory };
		await change(() =>
			perform(
				() => api.PUT('/api/apps/{slug}/cache', { ...path, body }),
				cache ? 'Restarting Redis.' : 'Starting Redis.'
			)
		);
	}

	async function remove() {
		const ok = await confirmAction({
			title: 'Remove Redis?',
			body: `Redis is stopped and what ${app.slug} stored in it is lost. ${app.slug} can no longer reach it.`,
			action: 'Remove Redis',
			danger: true
		});
		if (!ok) return;
		await change(() => perform(() => api.DELETE('/api/apps/{slug}/cache', path), 'Removing Redis.'));
	}
</script>

<section class="card max-w-xl">
	<div class="row">
		<h2>Redis</h2>
		{#if cache}<StatusBadge label={status.label} ok={status.ok} />{/if}
	</div>
	{#if cache?.down}<p class="error" role="alert">{cache.down}</p>{/if}
	{#if work.error}<p class="error" role="alert">{work.error}</p>{/if}
	{#if cache}
		<ServiceVariables {app} variables={REDIS_VARIABLES} started={cache.started_at} />
	{/if}
	<p class="muted">
		A cache for this app alone, in memory: a restart of Redis or of the server empties it. Do not keep anything in
		it that you cannot lose.
	</p>
	{#if !cache && work.job}<p role="status">Working…</p>
	{:else}
		<form class="stack" onsubmit={save}>
			<label>
				Memory limit in MiB <input type="number" bind:value={memory} min="32" max="16384" required />
			</label>
			<p class="muted">
				Redis keeps up to three quarters of it. When that is full, it drops the keys with an expiry time that were
				used longest ago.
			</p>
			<div class="flex flex-wrap gap-2">
				<button type="submit" disabled={busy || !!work.job}>
					{!cache ? 'Add Redis' : cache.started_at ? 'Save and restart' : 'Try again'}
				</button>
				{#if cache}
					<button type="button" class="danger" disabled={busy || !!work.job} onclick={remove}>
						Remove Redis
					</button>
				{/if}
			</div>
		</form>
	{/if}
</section>
