<script lang="ts">
	import type { Schemas } from '#lib/panel.svelte.ts';

	// What a deploy tells the app about its database or Redis.
	let {
		app,
		variables,
		started
	}: { app: Schemas['AppDetail']; variables: string[]; started?: number | null } = $props();

	const overridden = $derived(variables.filter((v) => app.env.includes(v)));
	/** The running version was made before the service was there. */
	const unaware = $derived(!!app.live && !!started && app.live.created_at < started);
</script>

{#if unaware}
	<p class="mt-3">
		<strong>Redeploy {app.slug}</strong> so that it gets the address and password.
	</p>
{/if}
<p class="muted mt-4">
	{app.slug} gets these variables on a deploy:
	{#each variables as v, i}<code>{v}</code>{i < variables.length - 1 ? ', ' : '.'}{/each}
</p>
{#if overridden.length}
	<p class="mt-3">
		Your own {overridden.length === 1 ? 'value' : 'values'} for {overridden.join(', ')} in the Environment tab
		{overridden.length === 1 ? 'is' : 'are'} used instead.
	</p>
{/if}
