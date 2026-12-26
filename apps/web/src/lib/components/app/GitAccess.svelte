<script lang="ts">
	import GitAccessFields from '#lib/components/app/GitAccessFields.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { tokenBody, tokenForm } from '#lib/source.ts';

	let {
		slug,
		access,
		onchange
	}: { slug: string; access?: Schemas['GitAccessView'] | null; onchange: () => Promise<void> } = $props();
	let form = $state(tokenForm());
	let busy = $state(false);
	const path = $derived({ params: { path: { slug } } });

	async function save(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const saved = await perform(
			() => api.PUT('/api/apps/{slug}/git-access', { ...path, body: tokenBody(form) }),
			'The Git host accepted the token. It is used from the next deploy.'
		);
		if (saved) {
			form = tokenForm();
			await onchange();
		}
		busy = false;
	}

	async function remove() {
		const ok = await confirmAction({
			title: 'Remove the access token?',
			body: `${slug} can no longer be deployed from a private repository. The running version stays up.`,
			action: 'Remove token',
			danger: true
		});
		if (!ok) return;
		busy = true;
		const removed = await perform(
			() => api.DELETE('/api/apps/{slug}/git-access', path),
			'Access token removed.'
		);
		if (removed) await onchange();
		busy = false;
	}
</script>

<section class="card">
	<div class="row">
		<h2>Private repository</h2>
		{#if access}<button type="button" class="danger" disabled={busy} onclick={remove}>Remove token</button>{/if}
	</div>
	<p class="muted mt-3">
		{#if access}
			A token for {access.host} was saved {when(access.saved_at)}. It is stored encrypted, never shown again
			and sent to no other host. Saving a new one replaces it.
		{:else}
			A public repository needs nothing here. For a private one, save an access token. It is stored encrypted
			and never shown again.
		{/if}
	</p>
	<form class="stack" onsubmit={save}>
		<GitAccessFields bind:form />
		<button type="submit" disabled={busy}>
			{busy ? 'Checking…' : access ? 'Replace token' : 'Check and save token'}
		</button>
	</form>
</section>
