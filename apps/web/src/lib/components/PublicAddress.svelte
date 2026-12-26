<script lang="ts">
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	// The one name under which the internet reaches webhooks and deploys with
	// a token. The panel itself is not there.
	let host = $state<string | null>();
	let wanted = $state('');
	let error = $state('');
	let busy = $state(false);
	let job = $state<Schemas['JobView'] | null>(null);
	const working = $derived(job?.state === 'queued' || job?.state === 'running');

	async function load() {
		const [settings, jobs] = await Promise.all([api.GET('/api/settings'), api.GET('/api/jobs')]);
		error = settings.data ? '' : message(settings.error);
		if (!settings.data) return;
		host = settings.data.public_api_host ?? null;
		job = jobs.data?.find((j) => j.kind === 'apply_public_api') ?? null;
	}

	$effect(() => {
		void load();
	});
	$effect(() => {
		if (!working) return;
		const timer = setInterval(() => void load(), 2000);
		return () => clearInterval(timer);
	});

	async function act(run: () => Promise<{ data?: Schemas['JobView']; error?: unknown; response: Response }>, done: string) {
		busy = true;
		if (await perform(run, done)) {
			wanted = '';
			await load();
		}
		busy = false;
	}

	async function save(e: SubmitEvent) {
		e.preventDefault();
		if (host) {
			const ok = await confirmAction({
				title: 'Move the public address?',
				body: `Webhooks and scripts that use ${host} stop working until you enter the new address there.`,
				action: 'Move it',
				danger: true
			});
			if (!ok) return;
		}
		const body = { host: wanted };
		await act(() => api.PUT('/api/settings/public-api', { body }), 'Saved. The address is being set up.');
	}

	async function close() {
		const ok = await confirmAction({
			title: 'Close the public address?',
			body: 'Webhooks and deploys with a token from outside stop working. New commits are still found every 5 minutes.',
			action: 'Close it',
			danger: true
		});
		if (ok) await act(() => api.DELETE('/api/settings/public-api'), 'The public address is closed.');
	}
</script>

<section class="card">
	<div class="row">
		<h2>Public address</h2>
		{#if host}
			<div class="flex items-center gap-2">
				{#if working}<StatusBadge label="Setting up" ok={null} />
				{:else if job?.state === 'failed'}<StatusBadge label="Failed" ok={false} />
				{:else}<StatusBadge label="Open" ok={true} />{/if}
				<button class="danger" disabled={busy} onclick={close}>Close</button>
			</div>
		{:else if host === null}<StatusBadge label="Closed" ok={null} />{/if}
	</div>
	{#if host}<p><code>https://{host}</code></p>{/if}
	{#if job?.state === 'failed'}
		<p class="error" role="alert">{job.last_error ?? 'The address could not be set up.'}</p>
	{/if}
	<p class="muted">
		The panel itself stays closed to the internet. This opens one name for two things only: your Git host can report a
		push, and a script can deploy with an API token. Nothing else answers there.
	</p>
	<form class="card" onsubmit={save}>
		<label>
			{host ? 'Move it to' : 'A name that no app uses'}
			<input bind:value={wanted} placeholder="hooks.example.com" autocomplete="off" spellcheck="false" required />
		</label>
		<p class="muted">
			Point its DNS at this server first. With a Cloudflare token and server addresses saved here, Keelhost does that.
		</p>
		<button type="submit" disabled={busy}>{host ? 'Move address' : 'Open address'}</button>
	</form>
	{#if error}<p class="error" role="alert">{error}</p>{/if}
</section>
