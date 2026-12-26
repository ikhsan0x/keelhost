<script lang="ts">
	import Images from '#lib/components/Images.svelte';
	import Paged from '#lib/components/Paged.svelte';
	import { resolve } from '$app/paths';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { bytes, pct, share } from '#lib/format.ts';
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	type Volume = Schemas['VolumeListItem'];
	let list = $state<Schemas['VolumeList'] | null>(null);
	let error = $state('');
	let deleting = $state(false);

	async function load() {
		const { data, error: err } = await api.GET('/api/volumes');
		if (data) list = data;
		error = data ? '' : message(err);
	}

	const waiting = $derived(!!list?.volumes.some((v) => v.busy));
	$effect(() => {
		void load();
		const timer = setInterval(() => void load(), waiting ? 3000 : 30000);
		return () => clearInterval(timer);
	});

	/** The panel raises "Volume almost full" at the same level. */
	const ALMOST_FULL_PCT = 90;

	const title = (v: Volume) => `${v.app}${v.database ? ' (database)' : ''}`;

	/** What is left of the data once the volume is gone. */
	function copies(v: Volume): string {
		if (v.database) return 'Backups made while the database ran hold a dump of it, if backups were set up then.';
		return v.backed_up_at
			? `A backup from ${when(v.backed_up_at)} holds its files.`
			: 'There is no backup of its files.';
	}

	async function destroy(v: Volume) {
		const ok = await confirmAction({
			title: `Delete the volume of ${title(v)}?`,
			body:
				`Everything in it is deleted for good${v.used_bytes == null ? '' : ` (${bytes(v.used_bytes)})`}. ` +
				`${copies(v)} This frees ${bytes(v.size_bytes)} on the server.`,
			action: 'Delete volume',
			danger: true,
			typeToConfirm: v.app
		});
		if (!ok) return;
		const params = { path: { app: v.app, of: v.database ? ('database' as const) : ('app' as const) } };
		deleting = true;
		if (await perform(() => api.DELETE('/api/volumes/{app}/{of}', { params }), 'Deleting the volume.')) await load();
		deleting = false;
	}
</script>

<svelte:head><title>Storage · Keelhost</title></svelte:head>

<h1>Storage</h1>
<h2>Volumes</h2>
<p class="muted">
	Data that apps keep across deploys. Deleting an app keeps its volume, and a new app with the same name gets the
	data back. Add or enlarge a volume from an app's Storage tab. A database has a volume of its own.
</p>
{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if list?.volumes.length}
	<div class="sheet">
		<Paged items={list.volumes} label="Volumes">
			{#snippet children(rows)}
				<table class="responsive">
					<thead>
						<tr>
							<th>Volume</th><th>App</th><th>Used</th><th>Size</th><th>Status</th><th>
								<span class="sr-only">Actions</span>
							</th>
						</tr>
					</thead>
					<tbody>
						{#each rows as v (`${v.app}:${v.database}`)}
							{@const used = v.used_bytes == null ? null : share(v.used_bytes, v.size_bytes)}
							<tr>
								<td data-label="Volume"><span><code>{v.app}</code>{v.database ? ' (database)' : ''}</span></td>
								<td data-label="App">
									{#if v.attached}
										<a href={resolve(`/apps/[slug]?tab=${v.database ? 'database' : 'storage'}`, { slug: v.app })}>{v.app}</a>
									{:else if v.has_app}<span class="muted">Not used by {v.app}</span>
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
								<td data-label="Actions">
									{#if !v.attached}
										<button class="danger" disabled={deleting || v.busy} onclick={() => destroy(v)}>
											{v.busy ? 'Working…' : 'Delete'}<span class="sr-only"> the volume of {title(v)}</span>
										</button>
									{/if}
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
<Images />
