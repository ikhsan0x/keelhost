<script lang="ts">
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';

	let {
		slug,
		builds,
		logId,
		onselect
	}: {
		slug: string;
		builds: Schemas['DeploymentView'][];
		logId?: number;
		onselect: (id: number) => void;
	} = $props();
	let buildLog = $state<{ id: number; text: string } | null>(null);
	let logError = $state('');

	$effect(() => {
		const id = logId;
		buildLog = null;
		logError = '';
		if (id == null) return;
		let cancelled = false;
		void api
			.GET('/api/apps/{slug}/deployments/{id}/build-log', { params: { path: { slug, id } } })
			.then(({ data, error: err }) => {
				if (cancelled) return;
				if (data) buildLog = { id, text: data.log };
				else logError = message(err);
			});
		return () => {
			cancelled = true;
		};
	});
</script>

<section class="card bg-forest text-white">
	<div class="row">
		<h2>Build logs</h2>
		{#if builds.length}<label>
				Deployment<select
					class="text-ink"
					value={logId}
					onchange={(e) => onselect(Number(e.currentTarget.value))}
				>
					{#each builds as d}<option value={d.id}>#{d.id} · {when(d.created_at)}</option>{/each}
				</select>
			</label>{/if}
	</div>
	{#if !builds.length}No build logs available for this source.
	{:else if logError}<p class="error">{logError}</p>
	{:else}<pre class="bg-black/20">{buildLog?.id === logId
				? buildLog?.text || 'Empty log'
				: 'Loading log…'}</pre>{/if}
</section>
