<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import { api, message, session, type Schemas } from '#lib/panel.svelte.ts';

	let token = $state('');
	let username = $state('');
	let password = $state('');
	let code = $state('');
	let enrollment = $state<Schemas['TotpEnrollment'] | null>(null);
	let recovery = $state<string[]>([]);
	let error = $state('');

	async function begin(e: SubmitEvent) {
		e.preventDefault();
		const { data, error: err } = await api.POST('/api/setup/begin', { body: { token, username } });
		enrollment = data ?? null;
		error = data ? '' : message(err);
	}

	async function complete(e: SubmitEvent) {
		e.preventDefault();
		const body = { token, username, password, code };
		const { data, error: err } = await api.POST('/api/setup/complete', { body });
		if (!data) return (error = message(err));
		recovery = data.recovery_codes;
		error = '';
	}

	async function done() {
		try {
			await session.refresh();
		} catch {
			error = message(null);
			return;
		}
		await goto(resolve('/'));
	}
</script>

<svelte:head><title>Set up Keelhost</title></svelte:head>

<h1 class="text-white">Set up Keelhost</h1>
<ol class="flex gap-2 text-white text-xs">
	{#each ['Account', 'Authenticator', 'Recovery'] as step, i}<li
			class="flex-1 border-t-2 pt-2"
			class:text-lime-active={i <= (recovery.length ? 2 : enrollment ? 1 : 0)}
		>
			{i + 1}. {step}
		</li>{/each}
</ol>

{#if recovery.length}
	<section class="card">
		<h2>Save your recovery codes</h2>
		<p>Each code signs you in once if you lose your phone. They are shown only now.</p>
		<pre>{recovery.join('\n')}</pre>
		{#if error}<p class="error" role="alert">{error}</p>{/if}<button onclick={done}>I saved them</button>
	</section>
{:else if enrollment}
	<form class="card" onsubmit={complete}>
		<p>Add this account to your authenticator app, then enter the code it shows.</p>
		<p>Secret: <code>{enrollment.secret}</code></p>
		<p class="muted">Or open: <code>{enrollment.otpauth_uri}</code></p>
		<label>
			Password (at least 12 characters)
			<input type="password" bind:value={password} autocomplete="new-password" required minlength="12" />
		</label>
		<label>
			Code from the app
			<input bind:value={code} inputmode="numeric" autocomplete="one-time-code" required />
		</label>
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		<button type="submit">Create account</button>
	</form>
{:else}
	<form class="card" onsubmit={begin}>
		<p>On the server, run <code>sudo -u keelhost keel bootstrap-token</code> and paste the token here.</p>
		<label>Setup token <input bind:value={token} required autocomplete="off" /></label>
		<label>Username <input bind:value={username} required autocomplete="username" /></label>
		{#if error}<p class="error" role="alert">{error}</p>{/if}
		<button type="submit">Continue</button>
	</form>
{/if}
