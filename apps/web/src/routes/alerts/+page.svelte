<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import { resolve } from '$app/paths';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';

	let alerts = $state<Schemas['AlertView'][]>([]);
	let filter = $state('All');
	let error = $state(false);
	let loaded = $state(false);

	async function load() {
		const selected = filter;
		const { data } = await api.GET('/api/alerts', {
			params: { query: { open: selected === 'Open', limit: 200 } }
		});
		if (filter !== selected) return;
		alerts = data ?? [];
		loaded = true;
		error = !data;
	}

	$effect(() => {
		void load();
	});

	const visible = $derived(
		alerts.filter((a) => filter === 'All' || (filter === 'Open' ? !a.resolved_at : !!a.resolved_at))
	);
	const KINDS: Record<string, string> = {
		disk_full: 'Disk almost full',
		memory_high: 'Memory high',
		app_down: 'App not answering',
		restart_loop: 'Restart loop',
		oom_killed: 'Out of memory',
		cpu_high: 'CPU at limit',
		backup_failed: 'Backup failed',
		volume_full: 'Volume almost full',
		task_failed: 'Scheduled task failed',
		database_down: 'Database not answering',
		cache_down: 'Redis not answering'
	};
</script>

<svelte:head><title>Alerts · Keelhost</title></svelte:head>

<h1>Alerts</h1>
<p class="muted">
	Keelhost checks disk, memory, app health and restarts in the background. Add a webhook in
	<a href={resolve('/settings')}>Settings</a> to get alerts in Slack, Discord or any HTTPS endpoint.
</p>
<div class="range justify-self-start">
	{#each ['All', 'Open', 'Resolved'] as f}<button
			class:active={filter === f}
			aria-pressed={filter === f}
			onclick={() => (filter = f)}
		>
			{f}
		</button>{/each}
</div>

{#if visible.length}
	<div class="sheet">
		<Paged items={visible} label="Alerts" reset={filter}>
			{#snippet children(rows)}
				<table class="responsive">
					<thead>
						<tr>
							<th>Status</th><th>What</th><th>Where</th><th>Message</th><th>Opened</th><th>Resolved</th>
						</tr>
					</thead>
					<tbody>
						{#each rows as a (a.id)}
							<tr>
								<td data-label="Status">
									<StatusBadge
										label={a.resolved_at ? 'resolved' : 'open'}
										ok={a.resolved_at ? true : false}
									/>
								</td>
								<td data-label="What">{KINDS[a.kind] ?? a.kind}</td>
								<td data-label="Where">{a.subject}</td>
								<td data-label="Message">{a.message}</td>
								<td data-label="Opened">{when(a.opened_at)}</td>
								<td data-label="Resolved">{when(a.resolved_at)}</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/snippet}
		</Paged>
	</div>
{:else if loaded}
	<p class="muted">{error ? 'Could not load alerts.' : 'No matching alerts.'}</p>
{:else}<div class="placeholder" role="status">Loading alerts…</div>{/if}
