<script lang="ts">
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let { account, onchange }: { account: Schemas['AccountView']; onchange: () => Promise<void> } = $props();
	let current = $state('');
	let next = $state('');
	let busy = $state(false);

	async function save(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const body = { current_password: current, new_password: next };
		const saved = await perform(
			() => api.PUT('/api/account/password', { body }),
			'Password changed. Other sessions are signed out.'
		);
		busy = false;
		if (!saved) return;
		current = next = '';
		await onchange();
	}
</script>

<section class="card">
	<h2>Password</h2>
	<p class="muted">
		Set on {when(account.password_changed_at)}. Changing it signs out every other session.
	</p>
	<form class="card" onsubmit={save}>
		<input class="sr-only" value={account.username} autocomplete="username" tabindex="-1" aria-hidden="true" readonly />
		<label>
			Current password
			<input type="password" bind:value={current} autocomplete="current-password" required />
		</label>
		<label>
			New password (at least 12 characters)
			<input type="password" bind:value={next} autocomplete="new-password" minlength="12" required />
		</label>
		<button type="submit" disabled={busy}>Change password</button>
	</form>
</section>
