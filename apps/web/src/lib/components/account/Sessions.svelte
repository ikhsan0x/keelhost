<script lang="ts">
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { api, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let { sessions, onchange }: { sessions: Schemas['SessionView'][]; onchange: () => Promise<void> } = $props();
	const FACTORS: Record<Schemas['SignedInWith'], string> = {
		authenticator: 'an authenticator code',
		recovery_code: 'a recovery code',
		passkey: 'a passkey'
	};
	let busy = $state(false);

	async function end(run: Parameters<typeof perform>[0], done: string) {
		busy = true;
		await perform(run, done);
		// Also after a failure: the session may have ended by itself.
		await onchange();
		busy = false;
	}

	const endOne = (id: string) =>
		end(() => api.DELETE('/api/account/sessions/{id}', { params: { path: { id } } }), 'Session signed out.');
	const endOthers = () => end(() => api.DELETE('/api/account/sessions'), 'Every other session is signed out.');
</script>

<section class="card">
	<div class="row">
		<h2>Where you are signed in</h2>
		{#if sessions.length > 1}
			<button class="danger" disabled={busy} onclick={endOthers}>Sign out the others</button>
		{/if}
	</div>
	<p class="muted">A session ends by itself after 30 minutes without use, and after 12 hours at most.</p>
	{#each sessions as s (s.id)}
		<div class="row border-t border-line pt-4">
			<div class="min-w-0">
				<strong>{s.browser || 'Unknown browser'}</strong>
				<div class="text-xs text-muted">
					Signed in {when(s.created_at)} with {FACTORS[s.signed_in_with]} · last active {when(s.last_seen)}
				</div>
			</div>
			{#if s.current}<StatusBadge label="This session" ok={true} />
			{:else}
				<button disabled={busy} aria-label={`Sign out ${s.browser}`} onclick={() => endOne(s.id)}>Sign out</button>
			{/if}
		</div>
	{/each}
</section>
