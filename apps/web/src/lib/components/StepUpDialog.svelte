<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import { api, message, session, type Schemas } from '#lib/panel.svelte.ts';
	import { passkeysSupported, usePasskey } from '#lib/passkey.ts';
	import KeyRound from '@lucide/svelte/icons/key-round';

	let code = $state('');
	let error = $state('');
	let busy = $state(false);
	let field = $state<HTMLInputElement>();
	let passkeyButton = $state<HTMLButtonElement>();
	const passkeys = $derived(!!session.me?.passkey_works_here && passkeysSupported());

	async function send(body: Schemas['StepUp']) {
		const { data, error: err } = await api.POST('/api/auth/step-up', { body });
		if (data) {
			session.me = data;
			session.finishStepUp(true);
		} else {
			error = message(err);
		}
	}

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		await send({ code });
		busy = false;
	}

	async function confirmWithPasskey() {
		busy = true;
		error = '';
		const { data, error: err } = await api.POST('/api/auth/step-up/passkey');
		if (!data) error = message(err);
		else {
			try {
				await send({ passkey: await usePasskey(data) });
			} catch (e) {
				error = (e as Error).message;
			}
		}
		busy = false;
	}

	$effect(() => {
		if (!session.stepUpOpen) return;
		code = '';
		error = '';
		(passkeyButton ?? field)?.focus();
	});
</script>

{#if session.stepUpOpen}
	<Modal title="Confirm it's you" onclose={() => session.finishStepUp(false)}>
		<form class="stack" onsubmit={submit}>
			{#if passkeys}
				<p>This action needs a fresh confirmation.</p>
				<button bind:this={passkeyButton} type="button" class="primary" disabled={busy} onclick={confirmWithPasskey}>
					<KeyRound size={16} />Use a passkey
				</button>
				<p class="muted">Or enter a fresh code from your authenticator app.</p>
			{:else}
				<p>This action needs a fresh code from your authenticator app.</p>
			{/if}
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
