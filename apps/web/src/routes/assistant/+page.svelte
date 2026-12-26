<script lang="ts">
	import { resolve } from '$app/paths';
	import Run from '#lib/components/assistant/Run.svelte';
	import { api, message, server, type Schemas } from '#lib/panel.svelte.ts';
	import { toasts } from '#lib/toast.svelte.ts';

	const SHOWN = 5;
	let info = $state<Schemas['AssistantView'] | null>(null);
	let runs = $state<Schemas['AssistantRunView'][]>([]);
	let loaded = $state(false);
	let error = $state('');
	let app = $state('');
	let question = $state('');
	let starting = $state(false);
	let all = $state(false);

	const busy = $derived(runs.some((r) => r.state === 'running'));
	const underWay = $derived(busy || runs.some((r) => r.plans.some((p) => p.state === 'running')));
	const ready = $derived(!!info?.enabled && !!info.provider);
	const visible = $derived(all ? runs : runs.slice(0, SHOWN));

	async function load() {
		const [assistant, list] = await Promise.all([
			api.GET('/api/assistant'),
			api.GET('/api/assistant/runs')
		]);
		if (assistant.data) info = assistant.data;
		if (list.data) runs = list.data;
		error = list.data ? '' : message(list.error);
		loaded = true;
	}
	$effect(() => {
		void load();
	});
	$effect(() => {
		if (!underWay) return;
		const timer = setInterval(() => void load(), 1500);
		return () => clearInterval(timer);
	});

	async function start(ask: boolean) {
		starting = true;
		const body = { app: app || null, question: ask ? question : null };
		const { data, error: err } = await api.POST('/api/assistant/runs', { body });
		starting = false;
		if (!data) {
			toasts.error(message(err));
			return;
		}
		if (ask) question = '';
		runs = [data, ...runs];
	}

	function submit(e: SubmitEvent) {
		e.preventDefault();
		void start(true);
	}
</script>

<svelte:head><title>Assistant · Keelhost</title></svelte:head>

<h1>Assistant</h1>
<p class="muted">
	Keelhost looks for known problems by itself: apps that crash, run out of memory or do not answer, failed
	deploys, full disks, domains that lead nowhere. That needs no AI and sends nothing anywhere. Plans from an AI app
	that is connected over MCP wait here too.
</p>

<section class="card">
	<div class="grid sm:grid-cols-[minmax(0,1fr)_auto] gap-3 items-end">
		<label>
			Look at
			<select bind:value={app}>
				<option value="">The whole server</option>
				{#each server.overview?.apps ?? [] as a (a.slug)}<option value={a.slug}>{a.slug}</option>{/each}
			</select>
		</label>
		<button class="primary" onclick={() => start(false)} disabled={starting || busy}>Check now</button>
	</div>
	{#if ready}
		<form class="stack border-t border-line pt-4" onsubmit={submit}>
			<label>
				Ask the AI
				<textarea
					rows="3"
					maxlength="2000"
					bind:value={question}
					placeholder="Why was the site slow last night?"
					required
				></textarea>
			</label>
			<div class="row">
				<p class="muted">
					Sent to {info?.provider?.model}{info?.provider?.share_logs ? ', with log lines if it asks for them' : ', without log lines'}.
				</p>
				<button type="submit" disabled={starting || busy}>Ask</button>
			</div>
		</form>
	{:else if info}
		<p class="muted border-t border-line pt-4">
			{info.enabled ? 'To ask questions in your own words, add an AI provider in' : 'The AI is turned off. Turn it on in'}
			<a href={resolve('/settings')}>Settings</a>.
		</p>
	{/if}
</section>

{#if error}<p class="error" role="alert">{error}</p>{/if}
{#each visible as run (run.id)}<Run {run} onchange={load} />{/each}
{#if runs.length > SHOWN && !all}
	<button class="justify-self-start" onclick={() => (all = true)}>Show {runs.length - SHOWN} older</button>
{/if}
{#if loaded && !error && !runs.length}<p class="muted">No checks yet.</p>{/if}
