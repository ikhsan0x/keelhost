<script lang="ts">
	import { api, message, session } from '#lib/panel.svelte.ts';

	let code = $state('');
	let error = $state('');
	let busy = $state(false);

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const { data, error: err } = await api.POST('/api/auth/step-up', { body: { code } });
		busy = false;
		if (data) {
			session.me = data;
			code = '';
			error = '';
			session.finishStepUp(true);
		} else {
			error = message(err);
		}
	}
	let prompt = $state<HTMLDialogElement>();
	$effect(() => {
		if (session.stepUpOpen) prompt?.showModal();
		else {
			code = '';
			error = '';
		}
	});
</script>

{#if session.stepUpOpen}
	<dialog bind:this={prompt} aria-label="Confirm identity" oncancel={() => session.finishStepUp(false)}>
		<form class="card" onsubmit={submit}>
			<h2>Confirm it's you</h2>
			<p>This action needs a fresh code from your authenticator app.</p>
			<label>
				Code
				<input bind:value={code} inputmode="numeric" autocomplete="one-time-code" required />
			</label>
			{#if error}<p class="error">{error}</p>{/if}
			<div class="row">
				<button type="button" onclick={() => session.finishStepUp(false)}>Cancel</button>
				<button type="submit" disabled={busy}>Confirm</button>
			</div>
		</form>
	</dialog>
{/if}
