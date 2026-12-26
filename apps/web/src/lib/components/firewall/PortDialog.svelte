<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import { parseAddresses, parsePorts, type OpenPort } from '#lib/firewall.ts';

	// `onsave` returns true once the change went through.
	let {
		initial,
		onsave,
		onclose
	}: {
		initial?: { port: number; transport: OpenPort['transport'] };
		onsave: (rule: OpenPort) => Promise<boolean>;
		onclose: () => void;
	} = $props();

	// The dialog is mounted anew each time it opens.
	// svelte-ignore state_referenced_locally
	let ports = $state(initial ? String(initial.port) : '');
	// svelte-ignore state_referenced_locally
	let transport = $state<OpenPort['transport']>(initial?.transport ?? 'tcp');
	let everyone = $state(false);
	let addresses = $state('');
	let note = $state('');
	let busy = $state(false);
	let error = $state('');

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		const range = parsePorts(ports);
		const from = everyone ? [] : parseAddresses(addresses);
		if (!range) error = 'Enter one port, or a range such as 8000-8010.';
		else if (!everyone && !from.length) error = 'Enter an address, or choose everyone.';
		else error = '';
		if (!range || error) return;
		busy = true;
		const saved = await onsave({ transport, ...range, from, note });
		busy = false;
		if (saved) onclose();
	}
</script>

<Modal title="Open a port" {onclose}>
	<form class="stack" onsubmit={submit}>
		<div class="grid grid-cols-[1fr_7rem] gap-3">
			<label>Port or range <input bind:value={ports} placeholder="8080" autocomplete="off" required /></label>
			<label>
				Protocol
				<select bind:value={transport}><option value="tcp">TCP</option><option value="udp">UDP</option></select>
			</label>
		</div>
		<fieldset>
			<legend>Who can connect</legend>
			<label><input type="radio" bind:group={everyone} value={false} /> Only these addresses</label>
			{#if !everyone}
				<input
					aria-label="Addresses"
					bind:value={addresses}
					placeholder="203.0.113.7, 198.51.100.0/24"
					autocomplete="off"
				/>
			{/if}
			<label><input type="radio" bind:group={everyone} value={true} /> Everyone</label>
		</fieldset>
		<label>Note <input bind:value={note} maxlength="64" placeholder="What is it for?" autocomplete="off" /></label>
		<p class="muted">
			Apps do not need this: they are reached through their domains. Open a port only for something you run on the
			server yourself.
		</p>
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		<div class="modal-actions">
			<button type="button" onclick={onclose}>Cancel</button>
			<button type="submit" disabled={busy}>{busy ? 'Opening…' : 'Open port'}</button>
		</div>
	</form>
</Modal>
