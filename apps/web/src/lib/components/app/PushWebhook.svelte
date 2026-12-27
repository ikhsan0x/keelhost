<script lang="ts">
	import CopyField from '#lib/components/CopyField.svelte';
	import WebhookSecret from '#lib/components/app/WebhookSecret.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	// Reporting pushes to the panel, so it does not wait for its next look.
	let {
		slug,
		repository,
		webhook,
		onchange
	}: {
		slug: string;
		repository: string;
		webhook?: Schemas['PushWebhookView'] | null;
		onchange: () => Promise<void>;
	} = $props();

	/** Undefined while unknown, null while there is no public address. */
	let host = $state<string | null>();
	let busy = $state(false);
	let made = $state<Schemas['PushWebhookCreated'] | null>(null);
	const path = $derived({ params: { path: { slug } } });

	$effect(() => {
		void api.GET('/api/settings').then(({ data }) => {
			if (data) host = data.public_api_host ?? null;
		});
	});

	async function create() {
		if (webhook) {
			const ok = await confirmAction({
				title: 'Make a new webhook?',
				body: 'The address and secret you have now stop working. Enter the new ones at your Git host.',
				action: 'Make a new one',
				danger: true
			});
			if (!ok) return;
		}
		busy = true;
		const done = await perform(() => api.POST('/api/apps/{slug}/push-webhook', path));
		if (done?.data) {
			made = done.data;
			await onchange();
		}
		busy = false;
	}

	async function remove() {
		const ok = await confirmAction({
			title: 'Remove the webhook?',
			body: 'New commits are still found, up to 5 minutes later. Delete the webhook at your Git host too.',
			action: 'Remove webhook',
			danger: true
		});
		if (!ok) return;
		busy = true;
		const removed = await perform(
			() => api.DELETE('/api/apps/{slug}/push-webhook', path),
			'Webhook removed.'
		);
		if (removed) await onchange();
		busy = false;
	}

	// A wrong secret matters until the right one has come.
	const refused = $derived(
		webhook?.last_refused_at && webhook.last_refused_at > (webhook.last_ok_at ?? 0) ? webhook.last_refused_at : null
	);
</script>

<div class="grid gap-3 mt-4 border-t border-line pt-4">
	<h3>Right after a push</h3>
	{#if webhook}
		{#if webhook.url}
			<CopyField label="Webhook address" value={webhook.url} />
		{:else}
			<p class="error" role="alert">
				Your Git host cannot reach it: there is no public address. <a href="/settings#api">Open one in Settings</a>.
			</p>
		{/if}
		<p class="muted">
			{webhook.last_ok_at
				? `Your Git host last called it ${when(webhook.last_ok_at)}.`
				: 'Your Git host has not called it yet.'}
		</p>
		{#if refused}
			<p class="error" role="alert">
				A request with a wrong secret came {when(refused)}. If that was your Git host, make a new webhook and enter its
				secret there.
			</p>
		{/if}
		<div class="flex flex-wrap gap-2">
			<button type="button" disabled={busy || !webhook.url} onclick={create}>New secret</button>
			<button type="button" class="danger" disabled={busy} onclick={remove}>Remove webhook</button>
		</div>
	{:else}
		<p class="muted">
			With a webhook, your Git host tells Keelhost about a push and the deploy starts within seconds.
			{#if host === null}
				It needs a public address first. <a href="/settings#api">Open one in Settings</a>.
			{/if}
		</p>
		{#if host}
			<div><button type="button" disabled={busy} onclick={create}>Set up a webhook</button></div>
		{/if}
	{/if}
</div>

{#if made}<WebhookSecret {made} {repository} onclose={() => (made = null)} />{/if}
