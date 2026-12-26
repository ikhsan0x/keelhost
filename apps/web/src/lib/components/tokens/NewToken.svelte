<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { LIFETIMES, RIGHTS } from '#lib/tokens.ts';

	let {
		oncreated,
		onclose
	}: { oncreated: (made: Schemas['TokenCreated']) => Promise<void>; onclose: () => void } = $props();

	const DEFAULT_DAYS = 90;
	let name = $state('');
	let rights = $state<Schemas['ApiRight'][]>([]);
	let every = $state(false);
	let chosen = $state<string[]>([]);
	let days = $state(DEFAULT_DAYS);
	let apps = $state<string[]>();
	let error = $state('');
	let busy = $state(false);

	$effect(() => {
		void api.GET('/api/apps').then(({ data, error: err }) => {
			if (data) apps = data.map((a) => a.slug);
			else error = message(err);
			// Without apps there is nothing to choose from.
			if (!data?.length) every = true;
		});
	});

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		error = '';
		// Asked here, before the panel asks for a second factor.
		if (!rights.length) error = 'Choose at least one right.';
		else if (!every && !chosen.length) error = 'Choose at least one app.';
		if (error) return;
		busy = true;
		const body = { name, rights, apps: every ? null : chosen, expires_in_days: days };
		const made = await perform(() => api.POST('/api/tokens', { body }));
		busy = false;
		if (made?.data) await oncreated(made.data);
	}
</script>

<Modal title="New API token" {onclose}>
	<form class="stack" onsubmit={submit}>
		<label>
			Name
			<input bind:value={name} placeholder="github-actions" maxlength="40" autocomplete="off" required />
		</label>
		<fieldset>
			<legend>What it may do</legend>
			{#each RIGHTS as right (right.value)}
				<label class="items-start!">
					<input type="checkbox" class="mt-0.5" bind:group={rights} value={right.value} />
					<span>{right.name} <span class="muted block font-normal">{right.text}</span></span>
				</label>
			{/each}
		</fieldset>
		<fieldset>
			<legend>On which apps</legend>
			<label>
				<input type="radio" bind:group={every} value={false} disabled={!apps?.length} /> Only these
			</label>
			{#if !every}
				<div class="grid gap-x-4 pl-6 sm:grid-cols-2 max-h-40 overflow-auto">
					{#each apps ?? [] as app (app)}
						<label><input type="checkbox" bind:group={chosen} value={app} /> {app}</label>
					{/each}
				</div>
			{/if}
			<label>
				<input type="radio" bind:group={every} value={true} />
				Every app, also later ones, and what belongs to the server
			</label>
		</fieldset>
		<label>
			Stops working after
			<select bind:value={days}>
				{#each LIFETIMES as l (l.days)}<option value={l.days}>{l.name}</option>{/each}
			</select>
		</label>
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		<div class="modal-actions">
			<button type="button" onclick={onclose}>Cancel</button>
			<button type="submit" disabled={busy}>Create token</button>
		</div>
	</form>
</Modal>
