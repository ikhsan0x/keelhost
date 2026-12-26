<script lang="ts">
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, session, when, type Schemas } from '#lib/panel.svelte.ts';
	import { createPasskey, passkeysSupported } from '#lib/passkey.ts';
	import { perform } from '#lib/perform.ts';
	import { toasts } from '#lib/toast.svelte.ts';
	import KeyRound from '@lucide/svelte/icons/key-round';
	import Plus from '@lucide/svelte/icons/plus';

	let { passkeys, onchange }: { passkeys: Schemas['PasskeyView'][]; onchange: () => Promise<void> } = $props();
	const supported = passkeysSupported();
	let name = $state('');
	let busy = $state(false);

	/** The step-up prompt offers a passkey only once there is one. */
	async function reload() {
		await Promise.all([onchange(), session.refresh().catch(() => {})]);
	}

	async function add(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		try {
			const begun = await perform(() => api.POST('/api/account/passkeys/begin'));
			if (begun?.data) {
				const body = await createPasskey(begun.data, name);
				if (await perform(() => api.POST('/api/account/passkeys', { body }), `${name.trim()} added.`)) {
					name = '';
					await reload();
				}
			}
		} catch (err) {
			toasts.error((err as Error).message);
		}
		busy = false;
	}

	async function remove(key: Schemas['PasskeyView']) {
		const ok = await confirmAction({
			title: `Remove ${key.name}?`,
			body: 'It can no longer sign in or confirm actions. If you lost the device, also sign out the other sessions below.',
			action: 'Remove passkey',
			danger: true
		});
		if (!ok) return;
		busy = true;
		const params = { path: { id: key.id } };
		if (await perform(() => api.DELETE('/api/account/passkeys/{id}', { params }), `${key.name} removed.`)) {
			await reload();
		}
		busy = false;
	}
</script>

<section class="card">
	<h2>Passkeys</h2>
	<p class="muted">
		Confirm it is you with a fingerprint, face, PIN or security key instead of a code. A passkey only works on
		the address it was made for, so a fake sign-in page cannot use it. Your password is still needed to sign in.
	</p>
	{#each passkeys as key (key.id)}
		<div class="row border-t border-line pt-4">
			<div class="flex gap-3 min-w-0">
				<span class="chip"><KeyRound size={18} /></span>
				<div class="min-w-0">
					<strong>{key.name}</strong>
					<div class="text-xs text-muted">
						{key.host} · {key.last_used_at ? `last used ${when(key.last_used_at)}` : `added ${when(key.created_at)}`}
						{#if key.synced}· synced{/if}
					</div>
				</div>
			</div>
			<div class="flex items-center gap-2">
				{#if !key.works_here}<StatusBadge label="Other address" ok={null} />{/if}
				<button class="danger" disabled={busy} aria-label={`Remove ${key.name}`} onclick={() => remove(key)}>
					Remove
				</button>
			</div>
		</div>
	{:else}
		<p>You have no passkeys yet.</p>
	{/each}
	{#if supported}
		<form class="flex flex-wrap items-end gap-2" onsubmit={add}>
			<label class="flex-1 min-w-48">
				Name of this device
				<input bind:value={name} placeholder="Work laptop" maxlength="64" required autocomplete="off" />
			</label>
			<button type="submit" disabled={busy}><Plus size={16} />Add a passkey</button>
		</form>
	{:else}
		<p class="muted">
			To add one, open the panel at <code>http://localhost:8470</code> through the SSH tunnel, or at an
			<code>https://</code> address. Browsers offer no passkeys here.
		</p>
	{/if}
</section>
