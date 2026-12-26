<script lang="ts">
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	let { plan, onchange }: { plan: Schemas['PlanView']; onchange: () => Promise<void> } = $props();
	let busy = $state(false);
	const STATES: Record<string, string> = {
		proposed: 'Waiting for you',
		running: 'Running',
		succeeded: 'Done',
		failed: 'Stopped',
		dismissed: 'Dismissed',
		expired: 'Expired'
	};
	const path = $derived({ params: { path: { id: plan.id } } });

	async function answer(run: Parameters<typeof perform>[0], done: string) {
		busy = true;
		await perform(run, done);
		// Also after a refusal: the plan may have expired or been answered elsewhere.
		await onchange();
		busy = false;
	}
	const approve = () =>
		answer(
			() => api.POST('/api/assistant/plans/{id}/approve', { ...path, body: { plan_hash: plan.plan_hash } }),
			'Approved. The steps run one after the other.'
		);
	const dismiss = () => answer(() => api.POST('/api/assistant/plans/{id}/dismiss', path), 'Plan dismissed.');

	function mark(i: number): string {
		if (i < plan.steps_done) return 'done';
		if (i > plan.steps_done) return '';
		return plan.state === 'running' ? 'running' : plan.state === 'failed' ? 'failed' : '';
	}
</script>

<div class="stack rounded-xl border border-line bg-canvas p-4">
	<div class="row">
		<h3>{plan.origin === 'ai' ? 'Plan from the AI' : 'Plan'}</h3>
		<StatusBadge
			label={STATES[plan.state] ?? plan.state}
			ok={plan.state === 'succeeded' ? true : plan.state === 'failed' ? false : null}
		/>
	</div>
	{#if plan.origin === 'ai'}<p class="muted">The AI says: “{plan.summary}”</p>{/if}
	<ol class="grid gap-1.5 list-decimal pl-5">
		{#each plan.steps as step, i}
			<li>
				{step}
				{#if mark(i)}<span class="muted">({mark(i)})</span>{/if}
			</li>
		{/each}
	</ol>
	{#if plan.error}<p class="error">{plan.error}</p>{/if}
	{#if plan.state === 'proposed'}
		<p class="muted">
			Nothing runs until you approve it with a fresh authenticator code or passkey. Exactly these steps run, and a failed
			step stops the rest.
		</p>
		<div class="actions">
			<button onclick={dismiss} disabled={busy}>Dismiss</button>
			<button class="primary" onclick={approve} disabled={busy}>Approve and run</button>
		</div>
	{:else if plan.state === 'expired'}
		<p class="muted">Plans are good for an hour. Check again to get a new one.</p>
	{/if}
</div>
