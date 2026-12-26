<script lang="ts">
	import { resolve } from '$app/paths';
	import Enrollment from '#lib/components/account/Enrollment.svelte';
	import Finish from '#lib/components/account/Finish.svelte';
	import Steps from '#lib/components/account/Steps.svelte';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';

	let token = $state('');
	let password = $state('');
	let code = $state('');
	let begun = $state<Schemas['RecoverBegun'] | null>(null);
	let recovery = $state<string[]>([]);
	let error = $state('');
	let busy = $state(false);

	async function begin(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const { data, error: err } = await api.POST('/api/recover/begin', { body: { token } });
		busy = false;
		begun = data ?? null;
		error = data ? '' : message(err);
	}

	async function complete(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const { data, error: err } = await api.POST('/api/recover/complete', { body: { token, password, code } });
		busy = false;
		if (!data) return (error = message(err));
		recovery = data.recovery_codes;
		error = '';
	}
</script>

<svelte:head><title>Recover the account · Keelhost</title></svelte:head>

<h1 class="text-white">Recover the account</h1>
<Steps steps={['Server token', 'New sign-in', 'Recovery']} current={recovery.length ? 2 : begun ? 1 : 0} />

{#if recovery.length}
	<Finish codes={recovery} />
{:else if begun}
	<form class="card" onsubmit={complete}>
		<p>
			Set a new password and authenticator for <strong>{begun.username}</strong>. The old password,
			authenticator, recovery codes and passkeys stop working when you finish.
		</p>
		<Enrollment enrollment={begun.enrollment} />
		<input class="sr-only" value={begun.username} autocomplete="username" tabindex="-1" aria-hidden="true" readonly />
		<label>
			New password (at least 12 characters)
			<input type="password" bind:value={password} autocomplete="new-password" required minlength="12" />
		</label>
		<label>
			Code from the app
			<input bind:value={code} inputmode="numeric" autocomplete="one-time-code" required />
		</label>
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		<button type="submit" disabled={busy}>Reset the account</button>
	</form>
{:else}
	<form class="card" onsubmit={begin}>
		<p>
			A recovery code or a passkey also replaces your authenticator code on the
			<a href={resolve('/login')}>sign-in page</a>. If you have neither, or forgot your password, reset the account
			from the server.
		</p>
		<p>Sign in over SSH, run <code>sudo -u keelhost keel recover</code> and paste the token here.</p>
		<label>Recovery token <input bind:value={token} required autocomplete="off" /></label>
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		<button type="submit" disabled={busy}>Continue</button>
	</form>
{/if}
