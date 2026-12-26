<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, message, session } from '#lib/panel.svelte.ts';
	import { passkeysSupported, usePasskey } from '#lib/passkey.ts';
	import { toasts } from '#lib/toast.svelte.ts';
	import KeyRound from '@lucide/svelte/icons/key-round';

	let username = $state('');
	let password = $state('');
	let code = $state('');
	let error = $state('');
	let busy = $state(false);
	/** True while the form asks for a passkey rather than a code. */
	let withPasskey = $state(false);
	let offered = $state(false);

	$effect(() => {
		if (!passkeysSupported()) return;
		void api.GET('/api/setup').then(({ data }) => {
			offered = withPasskey = data?.passkeys ?? false;
		});
	});

	/** The second factor for the request, or null after showing what went wrong. */
	async function factor() {
		if (!withPasskey) return { code };
		const { data, error: err } = await api.POST('/api/auth/login/passkey');
		if (!data) {
			error = message(err);
			return null;
		}
		try {
			return { passkey: await usePasskey(data) };
		} catch (e) {
			error = (e as Error).message;
			return null;
		}
	}

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		error = '';
		const second = await factor();
		if (second) {
			const body = { username, password, ...second };
			const { data, error: err } = await api.POST('/api/auth/login', { body });
			if (data) {
				session.me = data;
				const lost = data.signed_in_with === 'recovery_code';
				if (lost) toasts.info('Lost your authenticator? Replace it here within five minutes.');
				await goto(resolve(lost ? '/settings' : '/'));
			} else error = message(err);
		}
		busy = false;
	}
</script>

<svelte:head><title>Sign in · Keelhost</title></svelte:head>

<form class="card" onsubmit={submit}>
	<h1>Sign in</h1>
	<p class="muted">Manage your server and applications.</p>
	<label>Username <input bind:value={username} autocomplete="username" required /></label>
	<label>
		Password <input type="password" bind:value={password} autocomplete="current-password" required />
	</label>
	{#if !withPasskey}
		<label>
			Authenticator code or recovery code
			<input bind:value={code} autocomplete="one-time-code" required />
		</label>
	{/if}
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	{#if withPasskey}
		<button type="submit" disabled={busy}><KeyRound size={16} />Sign in with a passkey</button>
	{:else}
		<button type="submit" disabled={busy}>Sign in</button>
	{/if}
	{#if offered}
		<button type="button" class="plain" disabled={busy} onclick={() => (withPasskey = !withPasskey)}>
			{withPasskey ? 'Use a code instead' : 'Use a passkey instead'}
		</button>
	{/if}
</form>
<p class="text-center text-[13px] text-[#c1d4cf]">
	Locked out? <a class="text-white" href={resolve('/recover')}>Recover the account</a>
</p>
