<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import { parseAddresses } from '#lib/firewall.ts';
	import type { Schemas } from '#lib/panel.svelte.ts';

	// `onsave` returns true once the change went through.
	let {
		onsave,
		onclose
	}: {
		onsave: (rules: Schemas['BlockedAddress'][]) => Promise<boolean>;
		onclose: () => void;
	} = $props();

	let addresses = $state('');
	let note = $state('');
	let busy = $state(false);

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const saved = await onsave(parseAddresses(addresses).map((address) => ({ address, note })));
		busy = false;
		if (saved) onclose();
	}
</script>

<Modal title="Block addresses" {onclose}>
	<form class="stack" onsubmit={submit}>
		<label>
			Addresses or networks
			<textarea
				bind:value={addresses}
				rows="3"
				placeholder="198.51.100.7, 203.0.113.0/24"
				autocomplete="off"
				spellcheck="false"
				required
			></textarea>
		</label>
		<label>Note <input bind:value={note} maxlength="64" placeholder="Why?" autocomplete="off" /></label>
		<p class="muted">
			They can no longer reach your apps or any port you opened. SSH is not affected, so you cannot block yourself
			from the server.
		</p>
		<div class="modal-actions">
			<button type="button" onclick={onclose}>Cancel</button>
			<button type="submit" disabled={busy}>{busy ? 'Blocking…' : 'Block'}</button>
		</div>
	</form>
</Modal>
