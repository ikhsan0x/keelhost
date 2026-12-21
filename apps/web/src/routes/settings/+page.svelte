<script lang="ts">
	import { api, guarded, message, type Schemas } from '#lib/panel.svelte.ts';

	let settings = $state<Schemas['Settings'] | null>(null);
	let v4 = $state('');
	let v6 = $state('');
	let token = $state('');
	let note = $state('');
	let error = $state('');

	async function load() {
		const { data, error: err } = await api.GET('/api/settings');
		if (!data) {
			error = message(err);
			return;
		}
		settings = data ?? null;
		v4 = data?.public_ipv4 ?? '';
		v6 = data?.public_ipv6 ?? '';
	}

	$effect(() => {
		void load();
	});

	async function act(
		run: () => Promise<{ data?: unknown; error?: unknown; response?: Response }>,
		ok: string
	) {
		const r = await guarded(run);
		const failed = r.error !== undefined;
		error = failed ? message(r.error) : '';
		note = failed ? '' : ok;
		await load();
		return !failed;
	}

	async function saveAddresses(e: SubmitEvent) {
		e.preventDefault();
		const body = { public_ipv4: v4 || null, public_ipv6: v6 || null };
		await act(() => api.PUT('/api/settings/addresses', { body }), 'Addresses saved.');
	}

	async function saveToken(e: SubmitEvent) {
		e.preventDefault();
		if (await act(() => api.PUT('/api/settings/cloudflare', { body: { token } }), 'Cloudflare token saved.'))
			token = '';
	}

	let webhook = $state('');

	async function saveWebhook(e: SubmitEvent) {
		e.preventDefault();
		if (
			await act(
				() => api.PUT('/api/settings/alerts/webhook', { body: { url: webhook } }),
				'Alert webhook saved.'
			)
		)
			webhook = '';
	}

	async function testWebhook() {
		await act(
			() => api.POST('/api/settings/alerts/webhook/test'),
			'Test alert sent. Check where your webhook posts.'
		);
	}

	async function removeWebhook() {
		await act(() => api.DELETE('/api/settings/alerts/webhook'), 'Alert webhook removed.');
	}

	async function removeToken() {
		await act(() => api.DELETE('/api/settings/cloudflare'), 'Cloudflare token removed.');
	}
</script>

<svelte:head><title>Settings · Keelhost</title></svelte:head>

<h1>Settings</h1>
{#if note}<p role="status" class="rounded-xl bg-emerald-50 text-brand px-4 py-3">{note}</p>{/if}
{#if error}<p class="error">{error}</p>{/if}

<div class="grid xl:grid-cols-2 gap-4 items-start">
	<section class="card">
		<h2>Server addresses</h2>
		<p class="muted">
			Deploys point each app's domains at these addresses through Cloudflare DNS. Leave both empty to manage
			DNS yourself.
		</p>
		<form class="card" onsubmit={saveAddresses}>
			<label>Public IPv4 <input bind:value={v4} placeholder="203.0.113.10" /></label>
			<label>Public IPv6 <input bind:value={v6} placeholder="2001:db8::10" /></label>
			<button type="submit">Save</button>
		</form>
	</section>
	<section class="card">
		<h2>Cloudflare</h2>
		{#if settings?.cloudflare_configured}
			<p>A token is stored (encrypted). <button onclick={removeToken}>Remove</button></p>
		{/if}
		<p class="muted">
			Create an API token with Zone · DNS · Edit for your zones only. It is checked with Cloudflare before it
			is saved.
		</p>
		<form class="card" onsubmit={saveToken}>
			<label>API token <input type="password" bind:value={token} autocomplete="off" required /></label>
			<button type="submit">{settings?.cloudflare_configured ? 'Replace token' : 'Save token'}</button>
		</form>
	</section>
	<section class="card">
		<h2>Alert webhook</h2>
		{#if settings?.alerts_webhook_configured}
			<p>
				A webhook is stored (encrypted). <button onclick={testWebhook}>Send a test</button>
				<button onclick={removeWebhook}>Remove</button>
			</p>
		{/if}
		<p class="muted">
			Keelhost posts JSON to this HTTPS URL when an alert opens or resolves. Slack and Discord incoming
			webhooks work as they are. Private and local addresses are refused.
		</p>
		<form class="card" onsubmit={saveWebhook}>
			<label>
				Webhook URL <input
					type="password"
					bind:value={webhook}
					autocomplete="off"
					placeholder="https://hooks.slack.com/services/…"
					required
				/>
			</label>
			<button type="submit">
				{settings?.alerts_webhook_configured ? 'Replace webhook' : 'Save webhook'}
			</button>
		</form>
	</section>
</div>
