<script lang="ts">
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import NewToken from '#lib/components/tokens/NewToken.svelte';
	import TokenSecret from '#lib/components/tokens/TokenSecret.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { ending, rightName, scope, used } from '#lib/tokens.ts';
	import Plus from '@lucide/svelte/icons/plus';
	import Terminal from '@lucide/svelte/icons/terminal';

	let tokens = $state<Schemas['ApiTokenView'][]>();
	let error = $state('');
	let busy = $state(false);
	let making = $state(false);
	let made = $state<Schemas['TokenCreated'] | null>(null);

	async function load() {
		const { data, error: err } = await api.GET('/api/tokens');
		error = data ? '' : message(err);
		if (data) tokens = data;
	}

	$effect(() => {
		void load();
	});

	async function created(token: Schemas['TokenCreated']) {
		making = false;
		made = token;
		await load();
	}

	async function revoke(run: Parameters<typeof perform>[0], done: string) {
		busy = true;
		await perform(run, done);
		await load();
		busy = false;
	}

	async function revokeOne({ id, name, expired }: Schemas['ApiTokenView']) {
		const ok =
			expired ||
			(await confirmAction({
				title: `Revoke ${name}?`,
				body: 'Scripts that use it stop working at once. What it already started is finished.',
				action: 'Revoke token',
				danger: true
			}));
		if (!ok) return;
		await revoke(
			() => api.DELETE('/api/tokens/{id}', { params: { path: { id } } }),
			expired ? `${name} removed.` : `${name} revoked.`
		);
	}

	async function revokeAll() {
		const ok = await confirmAction({
			title: 'Revoke every API token?',
			body: 'Every script that calls this panel stops working at once, and needs a new token.',
			action: 'Revoke all',
			danger: true
		});
		if (ok) await revoke(() => api.DELETE('/api/tokens'), 'Every API token is revoked.');
	}
</script>

{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if tokens}
	<section class="card">
		<div class="row">
			<h2>Tokens for scripts</h2>
			<div class="flex flex-wrap gap-2">
				{#if tokens.length > 1}
					<button class="danger" disabled={busy} onclick={revokeAll}>Revoke all</button>
				{/if}
				<button class="primary" disabled={busy} onclick={() => (making = true)}><Plus size={16} />New token</button>
			</div>
		</div>
		<p class="muted">
			A token lets a script, a CI job or an AI app (over MCP) use this panel without signing in, with only the rights
			you choose. No token can delete apps, change your account or the firewall, or make other tokens.
		</p>
		{#each tokens as token (token.id)}
			{@const state = ending(token)}
			<div class="row border-t border-line pt-4">
				<div class="flex gap-3 min-w-0">
					<span class="chip"><Terminal size={18} /></span>
					<div class="min-w-0">
						<strong>{token.name}</strong>
						<div>{token.rights.map(rightName).join(', ')} · {scope(token.apps)}</div>
						<div class="text-xs text-muted">
							{used(token.last_used_at)} · {token.expired ? 'ended' : 'ends'} {when(token.expires_at)}
						</div>
					</div>
				</div>
				<div class="flex items-center gap-2">
					<StatusBadge label={state.label} ok={state.ok} />
					<button
						class="danger"
						disabled={busy}
						aria-label={`${token.expired ? 'Remove' : 'Revoke'} ${token.name}`}
						onclick={() => revokeOne(token)}
					>
						{token.expired ? 'Remove' : 'Revoke'}
					</button>
				</div>
			</div>
		{:else}
			<p>There are no API tokens.</p>
		{/each}
	</section>
{:else if !error}<div class="placeholder" role="status">Loading API tokens…</div>{/if}

{#if making}<NewToken oncreated={created} onclose={() => (making = false)} />{/if}
{#if made}<TokenSecret {made} onclose={() => (made = null)} />{/if}
