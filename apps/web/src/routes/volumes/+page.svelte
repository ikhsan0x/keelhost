<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import { resolve } from '$app/paths';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { bytes, pct, share } from '#lib/format.ts';
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';

	let list = $state<Schemas['VolumeList'] | null>(null);
	let error = $state('');

	async function load() {
		const { data, error: err } = await api.GET('/api/volumes');
		if (data) list = data;
		error = data ? '' : message(err);
	}

	$effect(() => {
		void load();
		const timer = setInterval(() => void load(), 30000);
		return () => clearInterval(timer);
	});

	/** The panel raises "Volume almost full" at the same level. */
	const ALMOST_FULL_PCT = 90;
</script>

<svelte:head><title>Volumes · Keelhost</title></svelte:head>

<h1>Volumes</h1>
<p class="muted">
	Data that apps keep across deploys. Deleting an app keeps its volume, and a new app with the same name gets the
	data back. Add a volume from an app's Storage tab. A database has a volume of its own.
</p>
{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if list?.volumes.length}
	<div class="sheet">
		<Paged items={list.volumes} label="Volumes">
			{#snippet children(rows)}
				<table class="responsive">
					<thead><tr><th>Volume</th><th>App</th><th>Used</th><th>Size</th><th>Status</th></tr></thead>
					<tbody>
						{#each rows as v (`${v.app}:${v.database}`)}
							{@const used = v.used_bytes == null ? null : share(v.used_bytes, v.size_bytes)}
							<tr>
								<td data-label="Volume"><code>{v.app}</code>{v.database ? ' (database)' : ''}</td>
								<td data-label="App">
									{#if v.has_app}
										<a href={resolve(`/apps/[slug]?tab=${v.database ? 'database' : 'storage'}`, { slug: v.app })}>{v.app}</a>
									{:else}<span class="muted">{v.database ? 'Database' : 'App'} deleted, data kept</span>{/if}
								</td>
								<td data-label="Used">
									<div class="grid gap-1.5 w-full max-w-48">
										<span>{bytes(v.used_bytes)}{used == null ? '' : ` (${pct(used)})`}</span>
										{#if used != null}
											<meter
												aria-label={`${v.app}${v.database ? ' database' : ''} usage`}
												min="0"
												max="100"
												high={ALMOST_FULL_PCT}
												optimum="0"
												value={used}
											></meter>
										{/if}
									</div>
								</td>
								<td data-label="Size">{bytes(v.size_bytes)}</td>
								<td data-label="Status">
									<StatusBadge label={v.mounted ? 'mounted' : 'not mounted'} ok={v.mounted} />
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/snippet}
		</Paged>
	</div>
	<p class="muted">Checked {when(list.checked_at)}</p>
{:else if list}
	<p class="card muted">
		{list.checked_at ? 'No volumes yet.' : 'Volumes have not been checked yet on this server.'}
	</p>
{:else if !error}<div class="placeholder" role="status">Loading volumes…</div>{/if}
