<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import { deploymentState, duration } from '#lib/format.ts';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let {
		app,
		running,
		onlog,
		onchange
	}: {
		app: Schemas['AppDetail'];
		running: boolean;
		onlog: (id: number) => void;
		onchange: () => Promise<void>;
	} = $props();
	let busy = $state(false);

	async function rollBack(d: Schemas['DeploymentView']) {
		const data = app.volume ? ' Data in the volume is not rolled back.' : '';
		const ok = await confirmAction({
			title: `Roll back to #${d.id}?`,
			body:
				`The image and port of #${d.id} run again, with the environment and limits set now.${data} ` +
				'The current version keeps serving until the old one answers. ' +
				'The next deploy uses the source in Settings again.',
			action: 'Roll back'
		});
		if (!ok) return;
		busy = true;
		const params = { path: { slug: app.slug, id: d.id } };
		const started = await perform(
			() => api.POST('/api/apps/{slug}/deployments/{id}/rollback', { params }),
			`Rolling back to #${d.id}.`
		);
		if (started) await onchange();
		busy = false;
	}
</script>

<h2>Jobs</h2>
{#if !app.jobs.length}<p class="muted">No jobs yet.</p>{:else}
	<div class="sheet">
		<Paged items={app.jobs} label="Jobs">
			{#snippet children(rows)}
				<table class="responsive">
					<thead><tr><th>Job</th><th>State</th><th>Updated</th><th>Error</th></tr></thead>
					<tbody>
						{#each rows as job (job.id)}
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
			{/snippet}
		</Paged>
	</div>
{/if}
<h2>Deployments</h2>
{#if !app.deployments.length}<p class="muted">No deployments yet.</p>{:else}
	<div class="sheet">
		<Paged items={app.deployments} label="Deployments">
			{#snippet children(rows)}
				<table class="responsive">
					<thead>
						<tr>
							<th>#</th><th>State</th><th>Commit</th><th>Image</th><th>Started</th><th>Duration</th><th>
								Error
							</th><th><span class="sr-only">Actions</span></th>
						</tr>
					</thead>
					<tbody>
						{#each rows as d (d.id)}
							<tr>
								<td data-label="#" class="whitespace-nowrap">{d.id}</td><td
									data-label="State"
									class="whitespace-nowrap"
								>
									{deploymentState(d.state)}
									{#if d.rollback_of}<small class="block">(rollback to #{d.rollback_of})</small>{/if}
								</td>
								<td data-label="Commit">
									<div class="flex flex-wrap items-center gap-2">
										{#if d.source_commit}
											<code title={d.source_commit}>{d.source_commit.slice(0, 12)}</code>
											{#if !d.rollback_of}<button class="whitespace-nowrap" onclick={() => onlog(d.id)}>
													Build log
												</button>{/if}
										{/if}
									</div>
								</td>
								<td data-label="Image" class="whitespace-nowrap">
									<code title={d.image_digest}>{d.image_digest?.slice(7, 19) ?? ''}</code>
								</td><td data-label="Started">
									{when(d.created_at)}
								</td><td data-label="Duration">{duration(d)}</td><td data-label="Error">{d.error ?? ''}</td>
								<td data-label="Actions">
									{#if d.can_roll_back}
										<button class="whitespace-nowrap" disabled={busy || running} onclick={() => rollBack(d)}>
											Roll back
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
{/if}
