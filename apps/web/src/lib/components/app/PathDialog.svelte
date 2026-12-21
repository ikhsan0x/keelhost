<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';

	// Asks for a name or path. `onsave` returns true once the change went through.
	let {
		title,
		label,
		hint,
		action,
		initial = '',
		onsave,
		onclose
	}: {
		title: string;
		label: string;
		hint?: string;
		action: string;
		initial?: string;
		onsave: (value: string) => Promise<boolean>;
		onclose: () => void;
	} = $props();

	// The dialog is mounted anew each time it opens.
	// svelte-ignore state_referenced_locally
	let value = $state(initial);
	let busy = $state(false);
	let field = $state<HTMLInputElement>();

	$effect(() => {
		if (!field) return;
		field.focus();
		// Select the name without folder and extension, the part that usually changes.
		const start = initial.lastIndexOf('/') + 1;
		const dot = initial.lastIndexOf('.');
		field.setSelectionRange(start, dot > start ? dot : initial.length);
	});

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const saved = await onsave(value);
		busy = false;
		if (saved) onclose();
	}
</script>

<Modal {title} {onclose}>
	<form class="stack" onsubmit={submit}>
		<label>
			{label}
			<input bind:this={field} bind:value autocomplete="off" autocapitalize="off" spellcheck="false" required />
		</label>
		{#if hint}<p class="muted">{hint}</p>{/if}
		<div class="modal-actions">
			<button type="button" onclick={onclose}>Cancel</button>
			<button type="submit" disabled={busy || value === initial}>{action}</button>
		</div>
	</form>
</Modal>
