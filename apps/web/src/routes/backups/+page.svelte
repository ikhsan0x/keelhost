<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import VolumeBackups from '#lib/components/VolumeBackups.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { toasts } from '#lib/toast.svelte.ts';
	import { bytes } from '#lib/format.ts';

	let overview = $state<Schemas['BackupOverview'] | null>(null);
	let snapshots = $state<Schemas['SnapshotView'][] | null>(null);
	let error = $state('');
	let formError = $state('');
	let busy = $state(false);

	let endpoint = $state('');
	let bucket = $state('');
	let prefix = $state('');
	let region = $state('');
	let accessKeyId = $state('');
	let secret = $state('');
	let password = $state('');
	let password2 = $state('');

	let enabled = $state(false);
	let daily = $state(7);
	let weekly = $state(4);
	let monthly = $state(6);

	async function load(withSchedule = true) {
		const { data, error: err } = await api.GET('/api/backups');
		if (!data) {
			error = message(err);
			return;
		}
		error = '';
		overview = data;
		// Polling must not overwrite a schedule that is being edited.
		if (withSchedule) {
			enabled = data.schedule.enabled;
			daily = data.schedule.keep_daily;
			weekly = data.schedule.keep_weekly;
			monthly = data.schedule.keep_monthly;
		}
	}

	$effect(() => {
		void load();
	});

	// Refresh while a backup runs, then report how it ended.
	let wasRunning = false;
	$effect(() => {
		const last = overview?.runs[0];
		if (wasRunning && overview && !overview.running && last) {
			if (last.state === 'failed') toasts.error(`Backup failed: ${last.error ?? 'see the runs below'}`);
			else toasts.success('Backup finished.');
		}
		wasRunning = running;
	});
	const running = $derived(overview?.running ?? false);
	const occupied = $derived(running || (overview?.restoring ?? false));
	$effect(() => {
		if (!occupied) return;
		const t = setInterval(() => void load(false), 3000);
		return () => clearInterval(t);
	});

	const savedVolumes = (r: Schemas['RunView']) => r.volumes.filter((v) => v.snapshot_id).length;

	async function act<T>(run: Parameters<typeof perform<T>>[0], done?: Parameters<typeof perform<T>>[1]) {
		busy = true;
		const result = await perform(run, done);
		if (result) await load();
		busy = false;
		return result;
	}

	async function saveTarget(e: SubmitEvent) {
		e.preventDefault();
		if (password !== password2) {
			formError = 'The two passwords differ.';
			return;
		}
		formError = '';
		const body = {
			endpoint,
			bucket,
			prefix: prefix || null,
			region: region || null,
			access_key_id: accessKeyId,
			secret_access_key: secret,
			password
		};
		const saved = await act(
			() => api.PUT('/api/backups/target', { body }),
			(data) =>
				data?.repository === 'existing'
					? 'Opened the existing backup repository with that password.'
					: 'Created a new encrypted backup repository. Store the password somewhere safe outside this server.'
		);
		if (saved) {
			secret = '';
			password = '';
			password2 = '';
		}
	}

	async function saveSchedule(e: SubmitEvent) {
		e.preventDefault();
		const body = { enabled, keep_daily: daily, keep_weekly: weekly, keep_monthly: monthly };
		await act(() => api.PUT('/api/backups/schedule', { body }), 'Schedule saved.');
	}

	async function runNow() {
		await act(() => api.POST('/api/backups/run'), 'Backup started.');
	}

	async function removeTarget() {
		const ok = await confirmAction({
			title: 'Remove the backup target?',
			body: 'Backups stop until you set a target again. The bucket and its snapshots are not touched, but the stored key and password are forgotten.',
			action: 'Remove target',
			danger: true
		});
		if (!ok) return;
		await act(() => api.DELETE('/api/backups/target'), 'Backup target removed. The bucket was not touched.');
	}

	async function loadSnapshots() {
		busy = true;
		const result = await perform(() => api.GET('/api/backups/snapshots'));
		busy = false;
		snapshots = result?.data ?? null;
	}
</script>

<svelte:head><title>Backups · Keelhost</title></svelte:head>

<h1>Backups</h1>
{#if error}<p class="error" role="alert">{error}</p>{/if}

<p class="muted">
	Keelhost backs up its own state (apps, settings, users, the audit log and the encrypted secrets), a dump of
	each database and the files in each app's volume to an S3-compatible bucket with restic, encrypted with your
	password. The files of an app can be put back below. The panel itself is restored on the server with
	<code>keel restore</code>; see the backups runbook.
</p>

{#if overview?.target}
	<div class="grid md:grid-cols-2 gap-4">
		<section class="card flex flex-col">
			<h2>Target</h2>
			<dl class="stack">
				<div>
					<dt class="muted">Repository</dt>
					<dd>
						<code>
							{overview.target.endpoint}/{overview.target.bucket}{overview.target.prefix
								? '/' + overview.target.prefix
								: ''}
						</code>
					</dd>
				</div>
				<div>
					<dt class="muted">Access key ID</dt>
					<dd><code>{overview.target.access_key_id}</code></dd>
				</div>
				<div>
					<dt class="muted">Last successful backup</dt>
					<dd>{overview.last_success_at ? when(overview.last_success_at) : 'Never'}</dd>
				</div>
			</dl>
			<div class="actions mt-auto">
				<button class="danger" onclick={removeTarget} disabled={busy}>Remove target</button>
				<button class="primary" onclick={runNow} disabled={busy || occupied}>
					{overview.running ? 'Backing up…' : overview.restoring ? 'Restoring…' : 'Back up now'}
				</button>
			</div>
		</section>
		<section class="card flex flex-col">
			<h2>Schedule</h2>
			<form class="flex flex-col gap-4 grow" onsubmit={saveSchedule}>
				<label><input type="checkbox" bind:checked={enabled} /> Back up once a day</label>
				<div class="grid grid-cols-3 gap-3">
					<label>Daily<input type="number" min="0" max="400" bind:value={daily} /></label>
					<label>Weekly<input type="number" min="0" max="400" bind:value={weekly} /></label>
					<label>Monthly<input type="number" min="0" max="400" bind:value={monthly} /></label>
				</div>
				<p class="muted">Number of snapshots to keep for each period.</p>
				<div class="actions mt-auto"><button type="submit" disabled={busy}>Save schedule</button></div>
			</form>
		</section>
	</div>
	<h2>Recent runs</h2>
	<div class="sheet">
		<Paged items={overview.runs} label="Backup runs">
			{#snippet children(rows)}
				<table class="responsive">
					<thead>
						<tr>
							<th>Started</th><th>Trigger</th><th>Result</th><th>Added</th><th>App files</th><th>Snapshot</th>
						</tr>
					</thead>
					<tbody>
						{#each rows as r (r.id)}
							<tr>
								<td data-label="Started">{when(r.started_at)}</td>
								<td data-label="Trigger">{r.trigger}</td>
								<td data-label="Result" class={r.state === 'failed' ? 'error' : ''}>
									{r.state}{r.error ? `: ${r.error}` : ''}
								</td>
								<td data-label="Added">
									{bytes(r.volumes.reduce((sum, v) => sum + v.bytes_added, r.bytes_added ?? 0))}
								</td>
								<td data-label="App files">
									{#if r.volumes.length === 0}
										–
									{:else}
										<details>
											<summary class={savedVolumes(r) < r.volumes.length ? 'error' : ''}>
												{savedVolumes(r)} of {r.volumes.length}
												{r.volumes.length === 1 ? 'app' : 'apps'}
											</summary>
											<ul>
												{#each r.volumes as v (v.app)}
													<li>
														{v.app}:
														{#if v.snapshot_id}
															{bytes(v.bytes)} in {v.files}
															{v.files === 1 ? 'file' : 'files'}{v.consistent
																? ''
																: ', copied while the app was running'}{v.note ? `, ${v.note}` : ''}
														{:else}
															<span class="error">not backed up, {v.note}</span>
														{/if}
													</li>
												{/each}
											</ul>
										</details>
									{/if}
								</td>
								<td data-label="Snapshot"><code>{r.snapshot_id?.slice(0, 8) ?? ''}</code></td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/snippet}
		</Paged>
	</div>

	<VolumeBackups blocked={occupied} onchange={() => load(false)} />

	<div class="row">
		<h2>Panel snapshots in the bucket</h2>
		<button class="justify-self-start" onclick={loadSnapshots} disabled={busy}>List snapshots</button>
	</div>
	{#if snapshots}
		{#if snapshots.length === 0}<p class="muted">None yet.</p>{/if}
		<Paged items={snapshots} label="Snapshots">
			{#snippet children(rows)}
				<ul>
					{#each rows as s (s.id)}
						<li><code>{s.id.slice(0, 8)}</code> · {s.time}</li>
					{/each}
				</ul>
			{/snippet}
		</Paged>
	{/if}
{/if}

<section class="card max-w-xl">
	<h2>{overview?.target ? 'Change target' : 'Set up backups'}</h2>
	<p class="muted">
		Use a bucket only Keelhost writes to, with a prefix per server. On Cloudflare R2 the endpoint is
		<code>https://&lt;account-id&gt;.r2.cloudflarestorage.com</code> and the region <code>auto</code>. The key
		is checked with restic before it is saved. Pointing at an existing repository needs its password.
	</p>
	<form class="card" onsubmit={saveTarget}>
		<label>
			Endpoint <input bind:value={endpoint} placeholder="https://s3.eu-central-1.amazonaws.com" required />
		</label>
		<label>Bucket <input bind:value={bucket} required /></label>
		<label>Prefix <input bind:value={prefix} placeholder="vps-1" /></label>
		<label>Region <input bind:value={region} placeholder="auto" /></label>
		<label>Access key ID <input bind:value={accessKeyId} autocomplete="off" required /></label>
		<label>Secret access key <input type="password" bind:value={secret} autocomplete="off" required /></label>
		<label>
			Repository password <input
				type="password"
				bind:value={password}
				autocomplete="new-password"
				minlength="16"
				required
			/>
		</label>
		<label>
			Repeat password <input
				type="password"
				bind:value={password2}
				autocomplete="new-password"
				minlength="16"
				required
			/>
		</label>
		{#if formError}<p class="error" role="alert">{formError}</p>{/if}
		<button type="submit" disabled={busy}>Save target</button>
	</form>
</section>
