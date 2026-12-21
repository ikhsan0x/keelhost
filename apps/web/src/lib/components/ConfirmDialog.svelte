<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import { confirmation } from '#lib/confirm.svelte.ts';

	const request = $derived(confirmation.request);
	let typed = $state('');
	let cancel = $state<HTMLButtonElement>();
	let field = $state<HTMLInputElement>();
	const ready = $derived(!request?.typeToConfirm || typed === request.typeToConfirm);

	$effect(() => {
		if (!request) return;
		typed = '';
		// Enter must not trigger a destructive action by accident.
		(field ?? cancel)?.focus();
	});

	function submit(e: SubmitEvent) {
		e.preventDefault();
		if (ready) confirmation.finish(true);
	}
</script>

{#if request}
	<Modal title={request.title} backdropCloses onclose={() => confirmation.finish(false)}>
		<form class="stack" onsubmit={submit}>
			<p>{request.body}</p>
			{#if request.typeToConfirm}
				<label>
					<span>Type <code>{request.typeToConfirm}</code> to confirm</span>
					<input bind:this={field} bind:value={typed} autocomplete="off" autocapitalize="off" />
				</label>
			{/if}
			<div class="modal-actions">
				<button bind:this={cancel} type="button" onclick={() => confirmation.finish(false)}>Cancel</button>
				<button type="submit" class:destructive={request.danger} disabled={!ready}>{request.action}</button>
			</div>
		</form>
	</Modal>
{/if}
