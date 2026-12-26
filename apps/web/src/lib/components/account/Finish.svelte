<script lang="ts">
	import { goto } from '$app/navigation';
	import { resolve } from '$app/paths';
	import RecoveryCodes from '#lib/components/account/RecoveryCodes.svelte';
	import { message, session } from '#lib/panel.svelte.ts';

	// Last step of setup and recovery: the panel already set the session cookie.
	let { codes }: { codes: string[] } = $props();
	let error = $state('');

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

<section class="card">
	<h2>Save your recovery codes</h2>
	<RecoveryCodes {codes} />
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	<button class="primary" onclick={done}>I saved them</button>
</section>
