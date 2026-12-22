<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import LogLines from '#lib/components/app/LogLines.svelte';
	import { runState } from '#lib/format.ts';
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';
	import { untrack } from 'svelte';

	let {
		slug,
		schedule,
		onclose
	}: { slug: string; schedule: Schemas['TaskScheduleView']; onclose: () => void } = $props();
	const REFRESH_MS = 2000;
	let runs = $state<Schemas['TaskRunView'][]>();
	let selected = $state<number>();
	let output = $state<Schemas['TaskRunOutput']>();
	let error = $state('');

	const id = untrack(() => schedule.id);

	$effect(() => {
		const path = { slug, id };
		let cancelled = false;
		let timer: ReturnType<typeof setTimeout>;
		async function load() {
			const { data, error: err } = await api.GET('/api/apps/{slug}/schedules/{id}/runs', { params: { path } });
			if (cancelled) return;
			error = data ? '' : message(err);
			if (!data) return;
			runs = data;
			selected ??= data[0]?.id;
			if (data.some((r) => r.state === 'running')) timer = setTimeout(load, REFRESH_MS);
		}
		void load();
		return () => {
			cancelled = true;
			clearTimeout(timer);
		};
	});

	// Read again when the chosen run ends: only then is there output.
	const chosen = $derived(runs?.find((r) => r.id === selected));
	const chosenKey = $derived(chosen && `${chosen.id} ${chosen.state}`);
	$effect(() => {
		if (!chosenKey) return;
		const run = untrack(() => selected!);
		let cancelled = false;
		void api
			.GET('/api/apps/{slug}/schedules/{id}/runs/{run}', { params: { path: { slug, id, run } } })
			.then(({ data, error: err }) => {
				if (cancelled) return;
				output = data;
				error = data ? '' : message(err);
			});
		return () => (cancelled = true);
	});
</script>

<Modal title={`Runs of ${schedule.name}`} wide backdropCloses {onclose}>
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	{#if runs && !runs.length}<p class="muted">It has not run yet.</p>
	{:else if runs}
		<label>
			Run
			<select bind:value={selected}>
				{#each runs as r (r.id)}
					<option value={r.id}>
						{when(r.started_at)} · {runState(r.state)}{r.trigger === 'manual' ? ' · by hand' : ''}
					</option>
				{/each}
			</select>
		</label>
		{#if output && output.id === selected}
			<div class="flex flex-wrap items-center gap-3 my-4 text-xs">
				<StatusBadge
					label={runState(output.state)}
					ok={output.state === 'running' ? null : output.state === 'succeeded'}
				/>
				{#if output.finished_at}<span class="muted">{output.finished_at - output.started_at} s</span>{/if}
				{#if output.error}<span class="break-words">{output.error}</span>{/if}
			</div>
			{#if output.state === 'running'}<p class="muted" role="status">The output appears when it ends.</p>
			{:else}
				<div class="bg-forest text-white rounded-xl">
					<LogLines lines={output.lines} label="Task output" empty="It did not print anything." />
				</div>
				<p class="muted mt-3">
					{#if output.truncated}Only the end is kept.{/if}
					Error output is red. Values of environment variables are shown as [NAME].
				</p>
			{/if}
		{/if}
	{:else if !error}<div class="placeholder" role="status">Loading runs…</div>{/if}
</Modal>
