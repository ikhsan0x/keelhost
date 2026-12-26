<script lang="ts">
	import { parseAddresses } from '#lib/firewall.ts';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { untrack } from 'svelte';

	let {
		slug,
		protection,
		onchange
	}: { slug: string; protection: Schemas['AppWebProtection']; onchange: () => Promise<void> } = $props();
	// As typed: the page polls while a job runs and must not overwrite it.
	let enabled = $state(untrack(() => protection.enabled));
	let from = $state(untrack(() => protection.allow_from.join('\n')));
	let busy = $state(false);

	async function save(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const body = { enabled, allow_from: parseAddresses(from) };
		const saved = await perform(
			() => api.PUT('/api/apps/{slug}/web-protection', { params: { path: { slug } }, body }),
			'Web protection saved. Routing is being updated.'
		);
		if (saved) {
			await onchange();
			enabled = protection.enabled;
			from = protection.allow_from.join('\n');
		}
		busy = false;
	}
</script>

<section class="card">
	<h2>Web protection</h2>
	<form class="stack" onsubmit={save}>
		<label class="flex items-center gap-2">
			<input type="checkbox" role="switch" bind:checked={enabled} />
			Hide secret files and add security headers
		</label>
		<p class="muted">
			Requests for <code>.env</code>, <code>.git</code> and similar files get a 404, and browsers are told to use HTTPS
			only. Headers the app sends itself are left alone.
		</p>
		<label>
			Who can open this app
			<textarea bind:value={from} rows="3" spellcheck="false" placeholder="203.0.113.7&#10;198.51.100.0/24"></textarea>
		</label>
		<p class="muted">One address or network per line. Empty means everyone; others get a 403.</p>
		<button type="submit" disabled={busy}>Save web protection</button>
	</form>
</section>
