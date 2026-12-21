<script lang="ts">
	import { api, guarded, message, when, type Schemas } from '#lib/panel.svelte.ts';
	import { bytes } from '#lib/format.ts';

	let overview = $state<Schemas['BackupOverview'] | null>(null);
	let snapshots = $state<Schemas['SnapshotView'][] | null>(null);
	let note = $state('');
	let error = $state('');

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

	async function load() {
		const { data, error: err } = await api.GET('/api/backups');
		if (!data) {
			error = message(err);
			return;
		}
		overview = data ?? null;
		if (data) {
			enabled = data.schedule.enabled;
			daily = data.schedule.keep_daily;
			weekly = data.schedule.keep_weekly;
			monthly = data.schedule.keep_monthly;
		}
	}

	$effect(() => {
		void load();
	});

	// Refresh while a backup runs.
	$effect(() => {
		if (!overview?.running) return;
		const t = setInterval(() => void load(), 3000);
		return () => clearInterval(t);
	});

	async function act(
		run: () => Promise<{ data?: unknown; error?: unknown; response?: Response }>,
		ok: string
	) {
		const r = await guarded(run);
		const failed = r.error !== undefined;
		error = failed ? message(r.error) : '';
		note = failed ? '' : ok;
		await load();
		return failed ? null : r;
	}

	async function saveTarget(e: SubmitEvent) {
		e.preventDefault();
		if (password !== password2) {
			error = 'The two passwords differ.';
			return;
		}
		const body = {
			endpoint,
			bucket,
			prefix: prefix || null,
			region: region || null,
			access_key_id: accessKeyId,
			secret_access_key: secret,
			password
		};
		const r = await act(() => api.PUT('/api/backups/target', { body }), 'Backup target saved.');
		if (r) {
			const state = (r.data as Schemas['TargetSaved'] | undefined)?.repository;
			note =
				state === 'existing'
					? 'Opened the existing backup repository with that password.'
					: 'Created a new encrypted backup repository. Store the password somewhere safe outside this server.';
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
		await act(() => api.DELETE('/api/backups/target'), 'Backup target removed. The bucket was not touched.');
	}

	async function loadSnapshots() {
		const r = await act(() => api.GET('/api/backups/snapshots'), '');
		snapshots = r ? ((r.data as Schemas['SnapshotView'][] | undefined) ?? []) : null;
	}
</script>

<svelte:head><title>Backups · Keelhost</title></svelte:head>

<h1>Backups</h1>
{#if note}<p role="status" class="rounded-xl bg-emerald-50 text-brand px-4 py-3">{note}</p>{/if}
{#if error}<p class="error">{error}</p>{/if}

<p class="muted">
	Keelhost backs up its own state (apps, settings, users, the audit log and the encrypted secrets) to an
	S3-compatible bucket with restic, encrypted with your password. App data volumes are not included yet.
	Restoring is done on the server with <code>keel restore</code>; see the backups runbook.
</p>

{#if overview?.target}
	<div class="grid md:grid-cols-2 gap-4">
		<section class="card">
			<h2>Target</h2>
			<p>
				<code>
					{overview.target.endpoint}/{overview.target.bucket}{overview.target.prefix
						? `/${overview.target.prefix}`
						: ''}
				</code>
				· key <code>{overview.target.access_key_id}</code>
				<button onclick={removeTarget}>Remove</button>
			</p>
			<p>
				Last successful backup: {overview.last_success_at ? when(overview.last_success_at) : 'never'}
				<button class="primary" onclick={runNow} disabled={overview.running}>
					{overview.running ? 'Backing up…' : 'Back up now'}
				</button>
			</p>
		</section>
		<section class="card">
			<h2>Schedule</h2>
			<form class="card" onsubmit={saveSchedule}>
				<label><input type="checkbox" bind:checked={enabled} /> Back up once a day</label>
				<label>Keep daily <input type="number" min="0" max="400" bind:value={daily} /></label>
				<label>Keep weekly <input type="number" min="0" max="400" bind:value={weekly} /></label>
				<label>Keep monthly <input type="number" min="0" max="400" bind:value={monthly} /></label>
				<button type="submit">Save schedule</button>
			</form>
		</section>
	</div>
	<h2>Recent runs</h2>
	<div class="sheet">
		<table class="responsive">
			<thead><tr><th>Started</th><th>Trigger</th><th>Result</th><th>Added</th><th>Snapshot</th></tr></thead>
			<tbody>
				{#each overview.runs as r (r.id)}
					<tr>
						<td data-label="Started">{when(r.started_at)}</td>
						<td data-label="Trigger">{r.trigger}</td>
						<td data-label="Result" class={r.state === 'failed' ? 'error' : ''}>
							{r.state}{r.error ? `: ${r.error}` : ''}
						</td>
						<td data-label="Added">{bytes(r.bytes_added)}</td>
						<td data-label="Snapshot"><code>{r.snapshot_id?.slice(0, 8) ?? ''}</code></td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>

	<h2>Snapshots in the bucket</h2>
	<button class="justify-self-start" onclick={loadSnapshots}>List snapshots</button>
	{#if snapshots}
		{#if snapshots.length === 0}<p class="muted">None yet.</p>{/if}
		<ul>
			{#each snapshots as s (s.id)}
				<li><code>{s.id.slice(0, 8)}</code> · {s.time}</li>
			{/each}
		</ul>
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
		<button type="submit">Save target</button>
	</form>
</section>
