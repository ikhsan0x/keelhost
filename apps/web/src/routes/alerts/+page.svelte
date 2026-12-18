<script lang="ts">
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';

	let alerts = $state<Schemas['AlertView'][]>([]);
	let openOnly = $state(false);
	let loaded = $state(false);

	async function load() {
		const { data } = await api.GET('/api/alerts', { params: { query: { open: openOnly, limit: 200 } } });
		alerts = data ?? [];
		loaded = true;
	}

	$effect(() => {
		void openOnly;
		void load();
	});

	const KINDS: Record<string, string> = {
		disk_full: 'Disk almost full',
		memory_high: 'Memory high',
		app_down: 'App not answering',
		restart_loop: 'Restart loop',
		oom_killed: 'Out of memory',
		cpu_high: 'CPU at limit',
		backup_failed: 'Backup failed',
		volume_full: 'Volume almost full'
	};
</script>

<svelte:head><title>Alerts · Keelhost</title></svelte:head>

<h1>Alerts</h1>
<p class="muted">
	Keelhost checks disk, memory, app health and restarts in the background. Add a webhook in
	<a href="/settings">Settings</a> to get alerts in Slack, Discord or any HTTPS endpoint.
</p>
<label class="inline"><input type="checkbox" bind:checked={openOnly} /> Open only</label>

{#if alerts.length}
	<table>
		<thead><tr><th>Status</th><th>What</th><th>Where</th><th>Message</th><th>Opened</th><th>Resolved</th></tr></thead>
		<tbody>
			{#each alerts as a (a.id)}
				<tr>
					<td><StatusBadge label={a.resolved_at ? 'resolved' : 'open'} ok={a.resolved_at ? true : false} /></td>
					<td>{KINDS[a.kind] ?? a.kind}</td>
					<td>{a.subject}</td>
					<td>{a.message}</td>
					<td>{when(a.opened_at)}</td>
					<td>{when(a.resolved_at)}</td>
				</tr>
			{/each}
		</tbody>
	</table>
{:else if loaded}
	<p class="muted">No alerts{openOnly ? ' are open' : ' so far'}.</p>
{/if}

<style>
	.inline {
		display: flex;
		gap: 0.4rem;
		align-items: center;
		margin-bottom: 0.75rem;
	}
</style>
