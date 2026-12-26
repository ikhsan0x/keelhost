<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import { resolve } from '$app/paths';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';

	const KINDS: Record<string, string> = {
		deploy: 'Deploy',
		rollback: 'Roll back',
		backup: 'Back up',
		apply_route: 'Update route',
		remove_app: 'Delete app',
		restore_volume: 'Restore files',
		grow_volume: 'Enlarge volume',
		destroy_volume: 'Delete volume',
		clean_images: 'Remove old images'
	};
	const FILTERS = ['All', 'Active', 'Succeeded', 'Failed'] as const;

	let jobs = $state<Schemas['JobView'][] | null>(null);
	let filter = $state<(typeof FILTERS)[number]>('All');
	let error = $state('');

	const active = (j: Schemas['JobView']) => j.state === 'queued' || j.state === 'running';
	const visible = $derived(
		(jobs ?? []).filter(
			(j) => filter === 'All' || (filter === 'Active' ? active(j) : j.state === filter.toLowerCase())
		)
	);

	$effect(() => {
		let stopped = false;
		let timer: ReturnType<typeof setTimeout>;
		async function load() {
			const { data, error: err } = await api.GET('/api/jobs');
			if (stopped) return;
			if (data) jobs = data;
			error = data ? '' : message(err);
			timer = setTimeout(load, data?.some(active) ? 2000 : 10000);
		}
		void load();
		return () => {
			stopped = true;
			clearTimeout(timer);
		};
	});
</script>

<svelte:head><title>Jobs · Keelhost</title></svelte:head>

<h1>Jobs</h1>
<p class="muted">The 50 most recent background jobs across all apps.</p>
<div class="range justify-self-start" role="group" aria-label="Job state">
	{#each FILTERS as f}
		<button class:active={filter === f} aria-pressed={filter === f} onclick={() => (filter = f)}>{f}</button>
	{/each}
</div>
{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if visible.length}
	<div class="sheet">
		<Paged items={visible} label="Jobs" reset={filter}>
			{#snippet children(rows)}
				<table class="responsive">
					<thead>
						<tr>
							<th>#</th><th>Job</th><th>App</th><th>State</th><th>Attempts</th><th>Updated</th><th>Error</th>
						</tr>
					</thead>
					<tbody>
						{#each rows as j (j.id)}
							<tr>
								<td data-label="#">{j.id}</td>
								<td data-label="Job">{KINDS[j.kind] ?? j.kind}</td>
								<td data-label="App">
									{#if j.app && j.kind !== 'remove_app' && j.kind !== 'destroy_volume'}
										<a href={resolve('/apps/[slug]', { slug: j.app })}>{j.app}</a>
									{:else}{j.app ?? '–'}{/if}
								</td>
								<td data-label="State">
									<StatusBadge
										label={j.state}
										ok={j.state === 'succeeded' ? true : j.state === 'failed' ? false : null}
									/>
								</td>
								<td data-label="Attempts">{j.attempts}</td>
								<td data-label="Updated">{when(j.updated_at)}</td>
								<td data-label="Error">{j.last_error ?? ''}</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/snippet}
		</Paged>
	</div>
{:else if jobs}<p class="card muted">{jobs.length ? 'No matching jobs.' : 'No jobs yet.'}</p>
{:else if !error}<div class="placeholder" role="status">Loading jobs…</div>{/if}
