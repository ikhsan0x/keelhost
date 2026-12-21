<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { PRESETS, presetName, splitCommand } from '#lib/schedule.ts';

	// Creates a schedule, or changes `initial`. Mounted anew each time it opens.
	let {
		slug,
		initial,
		onsaved,
		onclose
	}: {
		slug: string;
		initial?: Schemas['TaskScheduleView'];
		onsaved: () => Promise<void>;
		onclose: () => void;
	} = $props();

	const CUSTOM = 'custom';
	// svelte-ignore state_referenced_locally
	const start = initial;
	let name = $state(start?.name ?? '');
	let command = $state(start?.command.join('\n') ?? '');
	let cron = $state(start?.cron ?? PRESETS[2]!.cron);
	let preset = $state(!start || presetName(start.cron) ? (start?.cron ?? PRESETS[2]!.cron) : CUSTOM);
	let timeout_secs = $state(start?.timeout_secs ?? 300);
	let enabled = $state(start?.enabled ?? true);
	let busy = $state(false);

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const body = { name, cron: preset === CUSTOM ? cron : preset, command: splitCommand(command), timeout_secs, enabled };
		const saved = await perform(
			() =>
				start
					? api.PUT('/api/apps/{slug}/schedules/{id}', { params: { path: { slug, id: start.id } }, body })
					: api.POST('/api/apps/{slug}/schedules', { params: { path: { slug } }, body }),
			`Schedule ${name.trim()} saved.`
		);
		busy = false;
		if (!saved) return;
		onclose();
		await onsaved();
	}
</script>

<Modal title={start ? `Edit ${start.name}` : 'New schedule'} {onclose}>
	<form class="stack" onsubmit={submit}>
		<label>Name <input bind:value={name} maxlength="64" autocomplete="off" required /></label>
		<label>
			Command, one argument per line
			<textarea
				bind:value={command}
				rows="4"
				class="font-mono"
				placeholder={'php\nartisan\nschedule:run'}
				autocapitalize="off"
				spellcheck="false"
				required
			></textarea>
		</label>
		<p class="muted">
			This is not a shell: pipes, <code>&&</code> and <code>$VARIABLES</code> do nothing. The app's environment
			variables are set for the program; keep secrets there, not in the command.
		</p>
		<label>
			When
			<select bind:value={preset}>
				{#each PRESETS as p}<option value={p.cron}>{p.name}</option>{/each}
				<option value={CUSTOM}>Custom…</option>
			</select>
		</label>
		{#if preset === CUSTOM}
			<label>
				Cron expression (UTC)
				<input bind:value={cron} class="font-mono" maxlength="128" autocomplete="off" spellcheck="false" required />
			</label>
			<p class="muted">Minute, hour, day of month, month, day of week. Example: <code>30 2 * * 1-5</code></p>
		{/if}
		<label>
			Time limit in seconds
			<input type="number" bind:value={timeout_secs} min="10" max="3600" required />
		</label>
		<label class="flex items-center gap-2"><input type="checkbox" bind:checked={enabled} /> Enabled</label>
		<div class="modal-actions">
			<button type="button" onclick={onclose}>Cancel</button>
			<button type="submit" disabled={busy}>Save schedule</button>
		</div>
	</form>
</Modal>
