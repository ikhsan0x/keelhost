<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { timeLeft } from '#lib/firewall.ts';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let view = $state<Schemas['SshGuardView'] | null>(null);
	let error = $state('');
	let busy = $state(false);

	const badge = $derived(
		!view?.enabled
			? { label: 'Off', ok: null }
			: view.watching
				? { label: 'On', ok: true }
				: { label: 'Cannot read the SSH log', ok: false }
	);

	async function load() {
		const { data, error: err } = await api.GET('/api/firewall/ssh');
		if (data) view = data;
		error = data ? '' : message(err);
	}

	// Blocks come and go by themselves.
	$effect(() => {
		void load();
		const timer = setInterval(() => !busy && !document.hidden && void load(), 30_000);
		return () => clearInterval(timer);
	});

	async function run(change: () => ReturnType<typeof put>, done: string) {
		busy = true;
		const result = await perform(change, done);
		if (result?.data) view = result.data;
		busy = false;
	}

	const put = (enabled: boolean) => api.PUT('/api/firewall/ssh', { body: { enabled } });

	async function toggle() {
		if (!view) return;
		const enabled = !view.enabled;
		const ok =
			enabled ||
			(await confirmAction({
				title: 'Stop blocking failed SSH logins?',
				body: 'Addresses that are blocked now can try again right away, and nobody is blocked anymore.',
				action: 'Turn off',
				danger: true
			}));
		if (ok) await run(() => put(enabled), enabled ? 'Failed logins are blocked again.' : 'Blocking turned off.');
	}

	const unblock = (address: string) =>
		run(() => api.POST('/api/firewall/ssh/unblock', { body: { address } }), `${address} can log in again.`);
</script>

<div class="row mt-4">
	<div class="flex items-center gap-3">
		<h2>Failed SSH logins</h2>
		{#if view}<StatusBadge {...badge} />{/if}
	</div>
	{#if view}
		<button onclick={toggle} disabled={busy}>{view.enabled ? 'Turn off' : 'Turn on'}</button>
	{/if}
</div>
{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if view}
	<p class="muted -mt-2">
		Ten failed logins within ten minutes block an address from SSH for an hour, and for a day the next time in the
		same week. An address you logged in from during the last 30 days is never blocked.
	</p>
	{#if view.blocked.length}
		<div class="sheet">
			<Paged items={view.blocked} label="Addresses blocked from SSH">
				{#snippet children(rows)}
					<table class="responsive">
						<thead><tr><th>Address</th><th>Blocked for</th><th></th></tr></thead>
						<tbody>
							{#each rows as row (row.address)}
								<tr>
									<td data-label="Address"><code>{row.address}</code></td>
									<td data-label="Blocked for">{timeLeft(row.seconds_left)}</td>
									<td class="text-right">
										<button onclick={() => unblock(row.address)} disabled={busy}>Unblock</button>
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				{/snippet}
			</Paged>
		</div>
		{#if view.total > view.blocked.length}
			<p class="muted">{view.total - view.blocked.length} more addresses are blocked for a shorter time.</p>
		{/if}
	{:else if view.enabled}<p class="card muted">No address is blocked right now.</p>{/if}
{/if}
