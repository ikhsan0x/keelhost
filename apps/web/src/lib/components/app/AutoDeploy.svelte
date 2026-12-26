<script lang="ts">
	import PushWebhook from '#lib/components/app/PushWebhook.svelte';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let {
		slug,
		repository,
		auto,
		onchange
	}: {
		slug: string;
		repository: string;
		auto: Schemas['AutoDeployView'];
		onchange: () => Promise<void>;
	} = $props();
	let busy = $state(false);

	async function toggle(e: Event & { currentTarget: HTMLInputElement }) {
		const box = e.currentTarget;
		const enabled = box.checked;
		busy = true;
		const saved = await perform(
			() => api.PUT('/api/apps/{slug}/auto-deploy', { params: { path: { slug } }, body: { enabled } }),
			enabled ? 'New commits will be deployed automatically.' : 'Automatic deploys are off.'
		);
		if (saved) await onchange();
		// The switch shows what the panel has, also when nothing was saved.
		box.checked = auto.enabled;
		busy = false;
	}
</script>

<section class="card">
	<h2>Automatic deploys</h2>
	<label class="flex items-center gap-2 mt-3">
		<input type="checkbox" role="switch" checked={auto.enabled} disabled={busy} onchange={toggle} />
		Deploy new commits automatically
	</label>
	<p class="muted mt-3">
		Keelhost looks at the branch every 5 minutes. Each new commit is deployed once; if that fails, the running
		version stays and the next commit is tried.
	</p>
	{#if auto.enabled}
		{#if auto.error}<p class="error" role="alert">The last check failed: {auto.error}</p>{/if}
		<p class="muted">{auto.checked_at ? `Last checked ${when(auto.checked_at)}.` : 'Not checked yet.'}</p>
		<PushWebhook {slug} {repository} webhook={auto.webhook} {onchange} />
	{/if}
</section>
