<script lang="ts">
	import AccountSecurity from '#lib/components/account/AccountSecurity.svelte';
	import PublicAddress from '#lib/components/PublicAddress.svelte';
	import Provider from '#lib/components/assistant/Provider.svelte';
	import Tokens from '#lib/components/tokens/Tokens.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let settings = $state<Schemas['Settings'] | null>(null);
	let v4 = $state('');
	let v6 = $state('');
	let token = $state('');
	let busy = $state(false);
	let error = $state('');

	async function load() {
		const { data, error: err } = await api.GET('/api/settings');
		if (!data) {
			error = message(err);
			return;
		}
		error = '';
		settings = data;
		v4 = data?.public_ipv4 ?? '';
		v6 = data?.public_ipv6 ?? '';
	}

	$effect(() => {
		void load();
	});

	async function act(run: Parameters<typeof perform>[0], done: string) {
		busy = true;
		const ok = (await perform(run, done)) !== null;
		if (ok) await load();
		busy = false;
		return ok;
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
		const ok = await confirmAction({
			title: 'Remove the alert webhook?',
			body: 'Alerts still show in the panel, but nothing is sent to Slack, Discord or your endpoint anymore.',
			action: 'Remove webhook',
			danger: true
		});
		if (!ok) return;
		await act(() => api.DELETE('/api/settings/alerts/webhook'), 'Alert webhook removed.');
	}

	async function removeToken() {
		const ok = await confirmAction({
			title: 'Remove the Cloudflare token?',
			body: 'Deploys stop updating DNS records. Existing records stay as they are.',
			action: 'Remove token',
			danger: true
		});
		if (!ok) return;
		await act(() => api.DELETE('/api/settings/cloudflare'), 'Cloudflare token removed.');
	}
</script>

<svelte:head><title>Settings · Keelhost</title></svelte:head>

<h1>Settings</h1>
{#if error}<p class="error" role="alert">{error}</p>{/if}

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
			<button type="submit" disabled={busy}>Save</button>
		</form>
	</section>
	<section class="card">
		<h2>Cloudflare</h2>
		{#if settings?.cloudflare_configured}
			<div class="row">
				<p>A token is stored (encrypted).</p>
				<button class="danger" onclick={removeToken} disabled={busy}>Remove</button>
			</div>
		{/if}
		<p class="muted">
			Create an API token with Zone · DNS · Edit for your zones only. It is checked with Cloudflare before it
			is saved.
		</p>
		<form class="card" onsubmit={saveToken}>
			<label>API token <input type="password" bind:value={token} autocomplete="off" required /></label>
			<button type="submit" disabled={busy}>
				{settings?.cloudflare_configured ? 'Replace token' : 'Save token'}
			</button>
		</form>
	</section>
	<section class="card">
		<h2>Alert webhook</h2>
		{#if settings?.alerts_webhook_configured}
			<div class="row">
				<p>A webhook is stored (encrypted).</p>
				<div class="flex gap-2 flex-wrap">
					<button onclick={testWebhook} disabled={busy}>Send a test</button>
					<button class="danger" onclick={removeWebhook} disabled={busy}>Remove</button>
				</div>
			</div>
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
			<button type="submit" disabled={busy}>
				{settings?.alerts_webhook_configured ? 'Replace webhook' : 'Save webhook'}
			</button>
		</form>
	</section>
	<Provider />
</div>

<h2 class="text-lg mt-4" id="security">Account security</h2>
<AccountSecurity />

<h2 class="text-lg mt-4" id="api">API access</h2>
<Tokens />
<PublicAddress />
