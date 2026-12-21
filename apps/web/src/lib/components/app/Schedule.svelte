<script lang="ts">
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import ScheduleForm from '#lib/components/app/ScheduleForm.svelte';
	import ScheduleRuns from '#lib/components/app/ScheduleRuns.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { runState } from '#lib/format.ts';
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { presetName, showCommand } from '#lib/schedule.ts';
	import Plus from '@lucide/svelte/icons/plus';

	type Row = Schemas['TaskScheduleView'];
	let { slug, live, stopped }: { slug: string; live: boolean; stopped: boolean } = $props();
	const MAX = 20;
	let rows = $state<Row[]>();
	let error = $state('');
	let busy = $state(false);
	/** The open dialog. A form without a row makes a new schedule. */
	let open = $state<{ dialog: 'form'; row?: Row } | { dialog: 'runs'; row: Row } | null>(null);
	let timer: ReturnType<typeof setTimeout> | undefined;
	let generation = 0;

	async function load() {
		const request = ++generation;
		const { data, error: err } = await api.GET('/api/apps/{slug}/schedules', { params: { path: { slug } } });
		if (request !== generation) return;
		error = data ? '' : message(err);
		if (data) rows = data;
		clearTimeout(timer);
		// Often while something runs, otherwise now and then.
		timer = setTimeout(load, data?.some((s) => s.last_run?.state === 'running') ? 2000 : 15000);
	}

	$effect(() => {
		void load();
		return () => {
			generation++;
			clearTimeout(timer);
		};
	});

	const params = (row: Row) => ({ params: { path: { slug, id: row.id } } });

	async function change(run: () => Promise<unknown>) {
		busy = true;
		if (await run()) await load();
		busy = false;
	}

	const runNow = (row: Row) =>
		change(() =>
			perform(() => api.POST('/api/apps/{slug}/schedules/{id}/run', params(row)), `${row.name} started.`)
		);

	const toggle = (row: Row) =>
		change(() => {
			const { name, cron, command, timeout_secs } = row;
			const body = { name, cron, command, timeout_secs, enabled: !row.enabled };
			return perform(
				() => api.PUT('/api/apps/{slug}/schedules/{id}', { ...params(row), body }),
				`${name} is ${body.enabled ? 'on' : 'off'}.`
			);
		});

	async function remove(row: Row) {
		const ok = await confirmAction({
			title: `Delete ${row.name}?`,
			body: 'The schedule and the history of its runs are deleted. A run that is under way still ends by itself.',
			action: 'Delete schedule',
			danger: true
		});
		if (!ok) return;
		await change(() =>
			perform(() => api.DELETE('/api/apps/{slug}/schedules/{id}', params(row)), `${row.name} deleted.`)
		);
	}
</script>

<div class="row">
	<div>
		<h2>Schedule</h2>
		<p class="muted mt-1">
			Runs a command on a schedule in its own container, with the image, environment, limits and volume of
			this app.
		</p>
	</div>
	<button class="primary" disabled={(rows?.length ?? 0) >= MAX} onclick={() => (open = { dialog: 'form' })}>
		<Plus size={16} />New schedule
	</button>
</div>
{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if stopped}<p class="muted">The app is stopped, so scheduled runs are left out until it starts again.</p>
{:else if !live}<p class="muted">Nothing is deployed yet. Schedules start to run after the first deploy.</p>{/if}
{#if rows?.length}
	<div class="sheet">
		<table class="responsive">
			<thead>
				<tr>
					<th>Name</th><th>When</th><th>Next run</th><th>Last run</th><th>
						<span class="sr-only">Actions</span>
					</th>
				</tr>
			</thead>
			<tbody>
				{#each rows as s (s.id)}
					<tr>
						<td data-label="Name">
							<div class="min-w-0">
								<strong>{s.name}</strong>
								<code class="block mt-1 text-xs break-all">{showCommand(s.command)}</code>
							</div>
						</td>
						<td data-label="When">
							{#if presetName(s.cron)}<span title={s.cron}>{presetName(s.cron)}</span>
							{:else}<span><code>{s.cron}</code> UTC</span>{/if}
						</td>
						<td data-label="Next run">{s.enabled ? when(s.next_run_at) : 'Off'}</td>
						<td data-label="Last run">
							{#if s.last_run}
								<div class="grid gap-1 justify-items-start">
									<StatusBadge
										label={runState(s.last_run.state)}
										ok={s.last_run.state === 'running' ? null : s.last_run.state === 'succeeded'}
									/>
									<small>{when(s.last_run.started_at)}</small>
								</div>
							{:else}Never{/if}
						</td>
						<td>
							<div class="flex flex-wrap gap-2 md:justify-end">
								<button
									disabled={busy || !live || s.last_run?.state === 'running'}
									aria-label={`Run ${s.name} now`}
									onclick={() => runNow(s)}
								>
									Run now
								</button>
								<button aria-label={`Runs of ${s.name}`} onclick={() => (open = { dialog: 'runs', row: s })}>
									History
								</button>
								<button disabled={busy} aria-label={`Edit ${s.name}`} onclick={() => (open = { dialog: 'form', row: s })}>
									Edit
								</button>
								<button
									disabled={busy}
									aria-label={`Turn ${s.name} ${s.enabled ? 'off' : 'on'}`}
									onclick={() => toggle(s)}
								>
									{s.enabled ? 'Turn off' : 'Turn on'}
								</button>
								<button class="danger" disabled={busy} aria-label={`Delete ${s.name}`} onclick={() => remove(s)}>
									Delete
								</button>
							</div>
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>
{:else if rows}<p class="card muted">No schedules yet.</p>
{:else if !error}<div class="placeholder" role="status">Loading schedules…</div>{/if}

{#if open?.dialog === 'form'}
	<ScheduleForm {slug} initial={open.row} onsaved={load} onclose={() => (open = null)} />
{:else if open?.dialog === 'runs'}
	<ScheduleRuns {slug} schedule={open.row} onclose={() => (open = null)} />
{/if}
