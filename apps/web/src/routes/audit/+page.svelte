<script lang="ts">
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';

	const FILTERS = [
		{ value: '', label: 'Everything' },
		{ value: 'auth.', label: 'Sign-ins and accounts' },
		{ value: 'app.', label: 'Apps and deploys' },
		{ value: 'settings.', label: 'Settings' },
		{ value: 'alert.', label: 'Alerts' }
	];

	let events = $state<Schemas['AuditEventView'][]>([]);
	let next = $state<number | null>(null);
	let action = $state('');
	let error = $state('');
	let check = $state('');

	async function page(before: number | null) {
		const query = { limit: 50, ...(action ? { action } : {}), ...(before ? { before } : {}) };
		const { data, error: err } = await api.GET('/api/audit', { params: { query } });
		if (!data) return (error = message(err));
		error = '';
		events = before ? [...events, ...data.events] : data.events;
		next = data.next_before ?? null;
	}

	$effect(() => {
		void action;
		void page(null);
	});

	async function verify() {
		const { data } = await api.GET('/api/audit/verify');
		check = !data
			? 'Could not check the log.'
			: data.intact
				? 'The log is intact: every entry matches the hash chain.'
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
	<button onclick={verify}>Check integrity</button>
</div>
{#if check}<p>{check}</p>{/if}
{#if error}<p class="error">{error}</p>{/if}

{#if !events.length && !error}<p class="muted">No matching events.</p>{/if}
<div class="sheet">
	<table class="responsive">
		<thead><tr><th>#</th><th>When</th><th>Who</th><th>Action</th><th>Target</th><th>Detail</th></tr></thead>
		<tbody>
			{#each events as e (e.seq)}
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
</div>
{#if next}
	<button class="more justify-self-start" onclick={() => page(next)}>Older entries</button>
{/if}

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
	.more {
		margin-top: 0.75rem;
	}
</style>
