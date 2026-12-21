<script lang="ts">
	import Play from '@lucide/svelte/icons/play';
	import RotateCw from '@lucide/svelte/icons/rotate-cw';
	import Square from '@lucide/svelte/icons/square';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let {
		app,
		running,
		onchange
	}: {
		app: Schemas['AppDetail'];
		/** A job for this app is queued or running. */
		running: boolean;
		onchange: () => Promise<void>;
	} = $props();
	let busy = $state(false);
	const params = $derived({ params: { path: { slug: app.slug } } });

	async function run(change: Parameters<typeof perform>[0], done: string) {
		busy = true;
		if (await perform(change, done)) await onchange();
		busy = false;
	}

	async function stop() {
		const ok = await confirmAction({
			title: `Stop ${app.slug}?`,
			body:
				'Visitors see an error until you start or deploy it again. ' +
				'It stays stopped after a server restart, and raises no alerts. Its data is kept.',
			action: 'Stop app',
			danger: true
		});
		if (ok) await run(() => api.POST('/api/apps/{slug}/stop', params), `Stopping ${app.slug}.`);
	}

	async function restart() {
		const ok = await confirmAction({
			title: `Restart ${app.slug}?`,
			body:
				'It is unavailable for a few seconds. The same version starts with the settings it was deployed with; ' +
				'changed settings and variables need a deploy.',
			action: 'Restart'
		});
		if (ok) await run(() => api.POST('/api/apps/{slug}/restart', params), `Restarting ${app.slug}.`);
	}

	const start = () => run(() => api.POST('/api/apps/{slug}/start', params), `Starting ${app.slug}.`);
</script>

{#if app.live}
	{#if app.stopped}
		<button class="max-sm:flex-1" disabled={busy || running} onclick={start}><Play size={16} />Start</button>
	{:else}
		<button class="max-sm:flex-1" disabled={busy || running} onclick={restart}>
			<RotateCw size={16} />Restart
		</button>
		<button class="max-sm:flex-1" disabled={busy || running} onclick={stop}><Square size={16} />Stop</button>
	{/if}
{/if}
