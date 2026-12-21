<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, message, session } from '#lib/panel.svelte.ts';

	let username = $state('');
	let password = $state('');
	let code = $state('');
	let error = $state('');
	let busy = $state(false);

	async function submit(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const { data, error: err } = await api.POST('/api/auth/login', { body: { username, password, code } });
		busy = false;
		if (!data) return (error = message(err));
		session.me = data;
		await goto(resolve('/'));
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
	<label>
		Authenticator code or recovery code
		<input bind:value={code} autocomplete="one-time-code" required />
	</label>
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	<button type="submit" disabled={busy}>Sign in</button>
</form>
