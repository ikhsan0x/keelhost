<script lang="ts">
	import { duration } from '#lib/format.ts';
	import { when, type Schemas } from '#lib/panel.svelte.ts';

	let { app, onlog }: { app: Schemas['AppDetail']; onlog: (id: number) => void } = $props();
</script>

<h2>Jobs</h2>
{#if !app.jobs.length}<p class="muted">No jobs yet.</p>{:else}
	<div class="sheet">
		<table class="responsive">
			<thead><tr><th>Job</th><th>State</th><th>Updated</th><th>Error</th></tr></thead>
			<tbody>
				{#each app.jobs as job (job.id)}
					<tr>
						<td data-label="Job">{job.kind}</td><td data-label="State">{job.state}</td><td
							data-label="Updated"
						>
							{when(job.updated_at)}
						</td><td data-label="Error">{job.last_error ?? ''}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{/if}
<h2>Deployments</h2>
{#if !app.deployments.length}<p class="muted">No deployments yet.</p>{:else}
	<div class="sheet">
		<table class="responsive">
			<thead>
				<tr>
					<th>#</th><th>State</th><th>Commit</th><th>Image</th><th>Started</th><th>Duration</th><th>
						Error
					</th>
				</tr>
			</thead>
			<tbody>
				{#each app.deployments as d (d.id)}
					<tr>
						<td data-label="#">{d.id}</td><td data-label="State">{d.state}</td>
						<td data-label="Commit">
							{#if d.source_commit}
								<code title={d.source_commit}>{d.source_commit.slice(0, 12)}</code>
								<button onclick={() => onlog(d.id)}>Build log</button>
							{/if}
						</td>
						<td data-label="Image"><code>{d.image_digest ?? ''}</code></td><td data-label="Started">
							{when(d.created_at)}
						</td><td data-label="Duration">{duration(d)}</td><td data-label="Error">{d.error ?? ''}</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{/if}
