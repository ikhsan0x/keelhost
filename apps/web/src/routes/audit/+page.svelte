<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';

	import { toasts } from '#lib/toast.svelte.ts';

	const FILTERS = [
		{ value: '', label: 'Everything' },
		{ value: 'auth.', label: 'Sign-ins and accounts' },
		{ value: 'app.', label: 'Apps and deploys' },
		{ value: 'settings.', label: 'Settings' },
		{ value: 'firewall.', label: 'Firewall' },
		{ value: 'backup.', label: 'Backups' },
		{ value: 'job.', label: 'Background jobs' },
		{ value: 'setup.', label: 'First setup' },
		{ value: 'alert.', label: 'Alerts' }
	];

	let events = $state<Schemas['AuditEventView'][]>([]);
	let next = $state<number | null>(null);
	let action = $state('');
	let error = $state('');
	let broken = $state('');
	let checking = $state(false);
	let loaded = $state(false);

	async function page(before: number | null) {
		const query: { limit: number; action?: string; before?: number } = { limit: 50 };
		if (action) query.action = action;
		if (before) query.before = before;
		const { data, error: err } = await api.GET('/api/audit', { params: { query } });
		// The filter changed while this page was loading.
		if (query.action !== (action || undefined)) return;
		loaded = true;
		if (!data) {
			error = message(err);
			return;
		}
		error = '';
		events = before ? [...events, ...data.events] : data.events;
		next = data.next_before ?? null;
	}

	$effect(() => {
		events = [];
		next = null;
		loaded = false;
		error = '';
		void action;
		void page(null);
	});

	async function verify() {
		checking = true;
		const { data } = await api.GET('/api/audit/verify');
		checking = false;
		if (!data) return toasts.error('Could not check the log.');
		if (data.intact) toasts.success('The log is intact: every entry matches the hash chain.');
		// A broken chain stays on the page; it must not disappear on its own.
		broken = data.intact
			? ''
			: `The log was changed at entry ${data.broken_at}. Entries from there on cannot be trusted.`;
	}
</script>

<svelte:head><title>Audit log · Keelhost</title></svelte:head>

<h1>Audit log</h1>
<p class="muted">
	Every sign-in, change and alert is recorded here. Each entry is chained to the one before it, so edits show
	up.
</p>
<div class="bar card flex-wrap">
	<label>
		Show
		<select bind:value={action}>
			{#each FILTERS as f (f.value)}<option value={f.value}>{f.label}</option>{/each}
		</select>
	</label>
	<button onclick={verify} disabled={checking}>Check integrity</button>
</div>
{#if broken}<p class="error" role="alert">{broken}</p>{/if}
{#if error}<p class="error">{error}</p>{/if}

{#if events.length}
	<div class="sheet">
		<Paged
			items={events}
			label="Audit log"
			reset={action}
			more={next !== null ? () => page(next) : undefined}
		>
			{#snippet children(rows)}
				<table class="responsive">
					<thead>
						<tr><th>#</th><th>When</th><th>Who</th><th>Action</th><th>Target</th><th>Detail</th></tr>
					</thead>
					<tbody>
						{#each rows as e (e.seq)}
							<tr>
								<td data-label="#">{e.seq}</td>
								<td data-label="When">{when(e.at)}</td>
								<td data-label="Who">{e.actor}</td>
								<td data-label="Action"><code>{e.action}</code></td>
								<td data-label="Target">{e.target}</td>
								<td data-label="Detail" class="detail">{e.detail}</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/snippet}
		</Paged>
	</div>
{:else if !loaded}<div class="placeholder" role="status">Loading events…</div>
{:else if !error}<p class="muted">No matching events.</p>{/if}

<style>
	.bar {
		display: flex;
		gap: 1rem;
		align-items: end;
		margin-bottom: 0.75rem;
	}
	.detail {
		max-width: 18rem;
		overflow-wrap: anywhere;
		font-size: 0.85rem;
	}
</style>
