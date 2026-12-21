<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import { api, message, session } from '#lib/panel.svelte.ts';

	let code = $state('');
	let error = $state('');
	let busy = $state(false);
	let field = $state<HTMLInputElement>();

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const { data, error: err } = await api.POST('/api/auth/step-up', { body: { code } });
		busy = false;
		if (data) {
			session.me = data;
			session.finishStepUp(true);
		} else {
			error = message(err);
		}
	}
	$effect(() => {
		if (!session.stepUpOpen) return;
		code = '';
		error = '';
		field?.focus();
	});
</script>

{#if session.stepUpOpen}
	<Modal title="Confirm it's you" onclose={() => session.finishStepUp(false)}>
		<form class="stack" onsubmit={submit}>
			<p>This action needs a fresh code from your authenticator app.</p>
			<label>
				Code
				<input
					bind:this={field}
					bind:value={code}
					inputmode="numeric"
					autocomplete="one-time-code"
					required
				/>
			</label>
			{#if error}<p class="error" role="alert">{error}</p>{/if}
			<div class="modal-actions">
				<button type="button" onclick={() => session.finishStepUp(false)}>Cancel</button>
				<button type="submit" disabled={busy}>Confirm</button>
			</div>
		</form>
	</Modal>
{/if}
