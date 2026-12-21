<script lang="ts">
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let { slug, names, onchange }: { slug: string; names: string[]; onchange: () => Promise<void> } = $props();
	let newName = $state('');
	let value = $state('');
	let busy = $state(false);

	async function save(e: SubmitEvent) {
		e.preventDefault();
		const params = { path: { slug, name: newName } };
		busy = true;
		const saved = await perform(
			() => api.PUT('/api/apps/{slug}/env/{name}', { params, body: { value } }),
			'Variable saved. Deploy to apply changes.'
		);
		if (saved) {
			newName = '';
			value = '';
			await onchange();
		}
		busy = false;
	}

	async function remove(name: string) {
		const ok = await confirmAction({
			title: `Remove ${name}?`,
			body: `The stored value is deleted and cannot be shown again. ${slug} keeps using it until the next deploy.`,
			action: 'Remove variable',
			danger: true
		});
		if (!ok) return;
		const removed = await perform(
			() => api.DELETE('/api/apps/{slug}/env/{name}', { params: { path: { slug, name } } }),
			`${name} removed. Deploy to apply changes.`
		);
		if (removed) await onchange();
	}
</script>

<section class="card max-w-xl">
	<h2>Environment</h2>
	<p class="muted">
		Values are stored encrypted and never shown again. Changes apply on the next deploy.
	</p>
	<ul>
		{#each names as name (name)}
			<li class="row py-2 border-b border-line">
				<code>{name}</code> <button class="danger" aria-label={`Remove ${name}`} onclick={() => remove(name)}>Remove</button>
			</li>
		{/each}
	</ul>
	<form class="card" onsubmit={save}>
		<label>Name <input bind:value={newName} required /></label>
		<label>Value <input type="password" bind:value={value} autocomplete="off" required /></label>
		<button type="submit" disabled={busy}>Save</button>
	</form>
</section>
