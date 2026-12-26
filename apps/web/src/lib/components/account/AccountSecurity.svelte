<script lang="ts">
	import Authenticator from '#lib/components/account/Authenticator.svelte';
	import Passkeys from '#lib/components/account/Passkeys.svelte';
	import Password from '#lib/components/account/Password.svelte';
	import Sessions from '#lib/components/account/Sessions.svelte';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';

	let account = $state<Schemas['AccountView']>();
	let error = $state('');

	async function load() {
		const { data, error: err } = await api.GET('/api/account');
		error = data ? '' : message(err);
		if (data) account = data;
	}

	$effect(() => {
		void load();
	});
</script>

{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if account}
	<div class="grid xl:grid-cols-2 gap-4 items-start">
		<Passkeys passkeys={account.passkeys} onchange={load} />
		<Authenticator {account} onchange={load} />
		<Sessions sessions={account.sessions} onchange={load} />
		<Password {account} onchange={load} />
	</div>
{:else if !error}<div class="placeholder" role="status">Loading your account…</div>{/if}
