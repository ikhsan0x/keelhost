<script lang="ts">
	import Enrollment from '#lib/components/account/Enrollment.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import RecoveryCodes from '#lib/components/account/RecoveryCodes.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, message, session, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { toasts } from '#lib/toast.svelte.ts';

	let { account, onchange }: { account: Schemas['AccountView']; onchange: () => Promise<void> } = $props();
	/** At or below this many recovery codes the card warns. */
	const LOW_CODES = 2;
	const low = $derived(account.recovery_codes_left <= LOW_CODES);
	let enrollment = $state<Schemas['TotpEnrollment'] | null>(null);
	let codes = $state<string[]>([]);
	let code = $state('');
	let error = $state('');
	let busy = $state(false);

	async function begin() {
		busy = true;
		const begun = await perform(() => api.POST('/api/account/authenticator'));
		busy = false;
		code = '';
		error = '';
		enrollment = begun?.data ?? null;
	}

	async function confirm(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const { error: err, response } = await api.PUT('/api/account/authenticator', { body: { code } });
		busy = false;
		if (!response.ok) {
			error = message(err);
			return;
		}
		enrollment = null;
		toasts.success('New authenticator in use. The old one no longer works, and other sessions are signed out.');
		await onchange();
	}

	async function replaceCodes() {
		const ok = await confirmAction({
			title: 'Make new recovery codes?',
			body: 'The codes you saved before stop working.',
			action: 'Make new codes'
		});
		if (!ok) return;
		busy = true;
		const made = await perform(() => api.POST('/api/account/recovery-codes'));
		busy = false;
		if (!made?.data) return;
		codes = made.data.recovery_codes;
		await onchange();
		await session.refresh().catch(() => {});
	}
</script>

<section class="card">
	<h2>Authenticator app and recovery codes</h2>
	<div class="row">
		<div class="min-w-0">
			<strong>Authenticator app</strong>
			<p class="muted">In use since {when(account.authenticator_changed_at)}. Replace it when you change phones.</p>
		</div>
		<button disabled={busy} onclick={begin}>Replace</button>
	</div>
	<div class="row border-t border-line pt-4">
		<div class="min-w-0">
			<strong>Recovery codes</strong>
			<p class="muted">
				{low
					? 'You are almost out. Make new ones, so losing your authenticator does not lock you out.'
					: 'Each code signs you in once if you lose your authenticator.'}
			</p>
		</div>
		<div class="flex items-center gap-2">
			<StatusBadge label={`${account.recovery_codes_left} left`} ok={!low} />
			<button disabled={busy} onclick={replaceCodes}>Make new codes</button>
		</div>
	</div>
</section>

{#if enrollment}
	<Modal title="Replace your authenticator" onclose={() => (enrollment = null)}>
		<form class="stack" onsubmit={confirm}>
			<p>Scan this with the new app. The old one keeps working until you confirm a code from the new one.</p>
			<Enrollment {enrollment} />
			<label>
				Code from the new app
				<input bind:value={code} inputmode="numeric" autocomplete="one-time-code" required />
			</label>
			{#if error}<p class="error" role="alert">{error}</p>{/if}
			<div class="modal-actions">
				<button type="button" onclick={() => (enrollment = null)}>Cancel</button>
				<button type="submit" disabled={busy}>Use the new app</button>
			</div>
		</form>
	</Modal>
{/if}
{#if codes.length}
	<Modal title="Save your new recovery codes" onclose={() => (codes = [])}>
		<div class="stack">
			<RecoveryCodes {codes} />
			<div class="modal-actions">
				<button type="button" class="primary" onclick={() => (codes = [])}>I saved them</button>
			</div>
		</div>
	</Modal>
{/if}
