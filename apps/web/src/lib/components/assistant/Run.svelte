<script lang="ts">
	import Plan from '#lib/components/assistant/Plan.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { when, type Schemas } from '#lib/panel.svelte.ts';

	let { run, onchange }: { run: Schemas['AssistantRunView']; onchange: () => Promise<void> } = $props();
	const LEVELS: Record<string, string> = { critical: 'Critical', warning: 'Warning', info: 'Note' };
	const about = $derived(run.app ?? (run.proposed_by ? 'several apps' : 'the whole server'));
	const loose = $derived(run.plans.filter((p) => p.finding == null));
	const healthy = $derived(
		run.state !== 'running' && !run.proposed_by && !run.findings.length && !run.unexplained.length && !(run.error && !run.question)
	);
</script>

<section class="card" aria-busy={run.state === 'running'}>
	<div class="row">
		<h2>{run.proposed_by ? 'Proposal' : run.question ? 'Question' : 'Check'} · {about}</h2>
		<span class="muted">{when(run.created_at)}</span>
	</div>
	{#if run.question}<p class="whitespace-pre-wrap">{run.question}</p>{/if}
	{#if run.proposed_by}
		<p>From an AI app, over MCP with the API token <strong>{run.proposed_by}</strong>.</p>
	{/if}

	{#if run.state === 'running'}
		<p class="muted" role="status">
			{run.question ? 'Checking the server, then asking the AI. This can take two minutes…' : 'Checking…'}
		</p>
	{/if}
	{#if run.answer}
		<div class="stack rounded-xl bg-emerald-50 p-4">
			<h3>Answer from the AI</h3>
			<p class="whitespace-pre-wrap">{run.answer}</p>
			<p class="muted">Written by {run.model}. It can be wrong; check before you act on it.</p>
		</div>
	{/if}
	{#if run.error}
		<p class="error" role="alert">
			{run.question ? 'The AI did not answer' : 'The check did not finish'}: {run.error}.
		</p>
	{/if}
	{#each loose as plan (plan.id)}<Plan {plan} {onchange} />{/each}

	{#if run.question && run.findings.length}<h3>What Keelhost's own checks found</h3>{/if}
	{#each run.findings as f, i}
		<article class="stack border-t border-line pt-4 first-of-type:border-0 first-of-type:pt-0">
			<div class="row">
				<h3>{f.title}</h3>
				<StatusBadge
					label={LEVELS[f.severity] ?? f.severity}
					ok={f.severity === 'critical' ? false : null}
				/>
			</div>
			<p>{f.detail}</p>
			<ul class="grid gap-1 list-disc pl-5 text-muted">
				{#each f.advice as line}<li>{line}</li>{/each}
			</ul>
			{#each run.plans.filter((p) => p.finding === i) as plan (plan.id)}<Plan {plan} {onchange} />{/each}
		</article>
	{/each}
	{#if healthy}
		<p>
			{run.question ? "Keelhost's own checks found nothing wrong." : 'No known problem was found.'}
		</p>
	{/if}
	{#if run.unexplained.length}
		<div>
			<h3>Open alerts without a known cause</h3>
			<ul class="list-disc pl-5 mt-2">
				{#each run.unexplained as line}<li>{line}</li>{/each}
			</ul>
		</div>
	{/if}
</section>
