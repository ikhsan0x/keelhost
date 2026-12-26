<script lang="ts">
	import GrowVolume from '#lib/components/app/GrowVolume.svelte';
	import ServiceVariables from '#lib/components/app/ServiceVariables.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { downloadDump } from '#lib/files.ts';
	import { bytes, pct, share } from '#lib/format.ts';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { ENGINES, serviceJobs, serviceStatus, type Engine } from '#lib/services.ts';
	import Download from '@lucide/svelte/icons/download';
	import { untrack } from 'svelte';

	let { app, onchange }: { app: Schemas['AppDetail']; onchange: () => Promise<void> } = $props();
	const MIB = 1024 * 1024;

	const db = $derived(app.database);
	const path = $derived({ params: { path: { slug: app.slug } } });
	/** WordPress runs on MariaDB only. */
	const fixed = $derived(app.source.kind === 'template');
	// The page polls while a job runs; that must not overwrite what is typed.
	let engine = $state<Engine>(untrack(() => (app.source.kind === 'template' ? 'mariadb' : 'postgres')));
	let memory = $state(untrack(() => app.database?.memory_mib ?? 256));
	let size = $state(1024);
	let busy = $state(false);

	const info = $derived(ENGINES[db?.engine ?? engine]);
	const work = $derived(serviceJobs(app.jobs, 'database'));
	const job = $derived(work.job);
	const status = $derived(serviceStatus(db, !!job));

	async function change(run: () => Promise<unknown>) {
		busy = true;
		if (await run()) await onchange();
		busy = false;
	}

	const apply = (done: string) => {
		const body = { engine: db?.engine ?? engine, size_mib: db?.size_mib ?? size, memory_mib: memory };
		return change(() => perform(() => api.PUT('/api/apps/{slug}/database', { ...path, body }), done));
	};

	async function save(e: SubmitEvent) {
		e.preventDefault();
		if (!db) return apply('Creating the database.');
		const ok = await confirmAction({
			title: 'Restart the database?',
			body:
				`It starts again with this memory limit and the newest minor version of ${info.name}. ` +
				`${app.slug} cannot reach it for a few seconds. The data stays.`,
			action: 'Save and restart'
		});
		if (ok) await apply('Restarting the database.');
	}

	const dump = () =>
		change(() => perform(() => api.POST('/api/apps/{slug}/database/dump', path), 'Making a dump.'));

	async function remove() {
		const ok = await confirmAction({
			title: 'Remove the database?',
			body:
				`${info.name} is stopped and ${app.slug} can no longer reach it. The dump on this server is deleted. ` +
				`The volume with the data is kept: a new ${info.name} database for this app finds it again. ` +
				'You can delete it on the Storage page.',
			action: 'Remove database',
			danger: true,
			typeToConfirm: app.slug
		});
		if (!ok) return;
		await change(() =>
			perform(() => api.DELETE('/api/apps/{slug}/database', path), 'Removing the database.')
		);
	}
</script>

{#snippet memoryField()}
	<label>
		Memory limit in MiB <input type="number" bind:value={memory} min="128" max="16384" required />
	</label>
{/snippet}

{#if !db}
	<section class="card max-w-xl">
		<h2>Database</h2>
		<p class="muted mt-2">
			A database server for this app alone. Only this app can reach it; it has no port on the server or the
			internet. The app finds it through <code>DATABASE_URL</code>.
		</p>
		{#if job}<p role="status">Working…</p>
		{:else}
			<form class="stack mt-4" onsubmit={save}>
				{#if !fixed}
					<fieldset>
						<legend>Engine</legend>
						{#each Object.entries(ENGINES) as [id, e] (id)}
							<label><input type="radio" bind:group={engine} value={id} /> {e.title}</label>
						{/each}
					</fieldset>
				{/if}
				<label>
					Size in MiB <input type="number" bind:value={size} min="512" max="1048576" required />
				</label>
				{@render memoryField()}
				<p class="muted">The disk space is reserved right away. You can make it larger later, not smaller.</p>
				<button type="submit" disabled={busy}>Create database</button>
			</form>
		{/if}
	</section>
{:else}
	<div class="split">
		<div class="grid gap-4 content-start">
			<section class="card">
				<div class="row">
					<h2>{info.title}</h2>
					<StatusBadge label={status.label} ok={status.ok} />
				</div>
				{#if db.down}<p class="error" role="alert">{db.down}</p>{/if}
				{#if work.error}<p class="error" role="alert">{work.error}</p>{/if}
				{#each [['Used', db.used_bytes == null ? '–' : `${bytes(db.used_bytes)} of ${bytes(db.size_mib * MIB)} (${pct(share(db.used_bytes, db.size_mib * MIB))})`], ['Host and port', `db:${info.port}`], ['User and database', 'app']] as pair}
					<div class="row border-t border-line mt-3 pt-3 text-xs">
						<span class="text-muted">{pair[0]}</span><strong>{pair[1]}</strong>
					</div>
				{/each}
				<ServiceVariables {app} variables={info.variables} started={db.started_at} />
			</section>
			<section class="card">
				<div class="row">
					<h2>Dump</h2>
					<div class="flex flex-wrap gap-2">
						{#if db.dump}
							{@const latest = db.dump}
							<button onclick={() => downloadDump(app.slug, info.extension, latest.bytes)}><Download size={16} />Download</button>
						{/if}
						<button disabled={busy || !!job || !db.started_at} onclick={dump}>Make a dump</button>
					</div>
				</div>
				{#if db.dump_error}<p class="error" role="alert">The last dump failed: {db.dump_error}</p>{/if}
				<p class="mt-3">
					{db.dump ? `Made ${when(db.dump.at)}, ${bytes(db.dump.bytes)}.` : 'No dump yet.'}
				</p>
				<p class="muted mt-2">
					A copy of everything in the database, for <code>{info.reader}</code>. When backups are set up, each one
					stores a fresh dump off-site. Only the newest is kept on this server.
				</p>
			</section>
		</div>
		<div class="grid gap-4 content-start">
			<section class="card">
				<h2>Settings</h2>
				<form class="stack" onsubmit={save}>
					{@render memoryField()}
					<p class="muted">Saving also updates {info.name} to its newest minor version.</p>
					<button type="submit" disabled={busy || !!job}>
						{db.started_at ? 'Save and restart' : 'Try again'}
					</button>
				</form>
			</section>
			<section class="card">
				<h2>Size</h2>
				<GrowVolume {app} sizeMib={db.size_mib} database {onchange} />
			</section>
			<section class="card">
				<h2>Remove</h2>
				<p class="muted my-3">
					Stops {info.name}. The volume with the data is kept until you delete it on the Storage page.
				</p>
				<button class="danger" disabled={busy || !!job} onclick={remove}>Remove database</button>
			</section>
		</div>
	</div>
{/if}
