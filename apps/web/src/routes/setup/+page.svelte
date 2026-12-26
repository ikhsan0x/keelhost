<script lang="ts">
	import Enrollment from '#lib/components/account/Enrollment.svelte';
	import Finish from '#lib/components/account/Finish.svelte';
	import Steps from '#lib/components/account/Steps.svelte';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';

	let token = $state('');
	let username = $state('');
	let password = $state('');
	let code = $state('');
	let enrollment = $state<Schemas['TotpEnrollment'] | null>(null);
	let recovery = $state<string[]>([]);
	let error = $state('');
	let busy = $state(false);

	async function begin(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const { data, error: err } = await api.POST('/api/setup/begin', { body: { token, username } });
		busy = false;
		enrollment = data ?? null;
		error = data ? '' : message(err);
	}

	async function complete(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const body = { token, username, password, code };
		const { data, error: err } = await api.POST('/api/setup/complete', { body });
		busy = false;
		if (!data) return (error = message(err));
		recovery = data.recovery_codes;
		error = '';
	}
</script>

<svelte:head><title>Set up Keelhost</title></svelte:head>

<h1 class="text-white">Set up Keelhost</h1>
<Steps steps={['Account', 'Authenticator', 'Recovery']} current={recovery.length ? 2 : enrollment ? 1 : 0} />

{#if recovery.length}
	<Finish codes={recovery} />
{:else if enrollment}
	<form class="card" onsubmit={complete}>
		<p>Scan this with your authenticator app, then enter the code it shows.</p>
		<Enrollment {enrollment} />
		<label>
			Password (at least 12 characters)
			<input type="password" bind:value={password} autocomplete="new-password" required minlength="12" />
		</label>
		<label>
			Code from the app
			<input bind:value={code} inputmode="numeric" autocomplete="one-time-code" required />
		</label>
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		<button type="submit" disabled={busy}>Create account</button>
	</form>
{:else}
	<form class="card" onsubmit={begin}>
		<p>On the server, run <code>sudo -u keelhost keel bootstrap-token</code> and paste the token here.</p>
		<label>Setup token <input bind:value={token} required autocomplete="off" /></label>
		<label>Username <input bind:value={username} required autocomplete="username" /></label>
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		<button type="submit" disabled={busy}>Continue</button>
	</form>
{/if}
