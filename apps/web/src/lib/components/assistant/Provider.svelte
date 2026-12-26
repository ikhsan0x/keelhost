<script lang="ts">
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { toasts } from '#lib/toast.svelte.ts';

	let info = $state<Schemas['AssistantView'] | null>(null);
	let form = $state({ base_url: '', model: '', api_key: '', share_logs: false, daily_tokens: 200000 });
	let busy = $state(false);
	let error = $state('');

	function show(view: Schemas['AssistantView']) {
		info = view;
		form.api_key = '';
		if (!view.provider) return;
		const { base_url, model, share_logs, daily_tokens } = view.provider;
		form = { base_url, model, share_logs, daily_tokens, api_key: '' };
	}

	async function load() {
		const { data, error: err } = await api.GET('/api/assistant');
		if (data) show(data);
		else error = message(err);
	}
	$effect(() => {
		void load();
	});

	async function act(work: () => Promise<void>) {
		busy = true;
		await work();
		busy = false;
	}

	const save = (e: SubmitEvent) => {
		e.preventDefault();
		return act(async () => {
			const body = { ...form, api_key: form.api_key || null };
			const saved = await perform(() => api.PUT('/api/assistant/provider', { body }), 'AI provider saved.');
			if (saved?.data) show(saved.data);
		});
	};

	const test = () =>
		act(async () => {
			const { data, error: err } = await api.POST('/api/assistant/provider/test');
			if (!data) toasts.error(message(err));
			else if (data.uses_tools) toasts.success('The model answered and can look at your server.');
			else
				toasts.info(
					'The model answered but did not use the tool it was given. Pick one that supports tool calling.'
				);
		});

	const toggle = (enabled: boolean) =>
		act(async () => {
			const done = await perform(
				() => api.PUT('/api/assistant/enabled', { body: { enabled } }),
				enabled ? 'AI turned on.' : 'AI turned off. Nothing more is sent, and AI apps connected over MCP get no answer.'
			);
			if (done?.data) show(done.data);
		});

	const remove = () =>
		act(async () => {
			const ok = await confirmAction({
				title: 'Remove the AI provider?',
				body: 'Its address, model and API key are deleted from this server. Checks without the AI keep working.',
				action: 'Remove provider',
				danger: true
			});
			if (!ok) return;
			if (await perform(() => api.DELETE('/api/assistant/provider'), 'AI provider removed.')) {
				form = { base_url: '', model: '', api_key: '', share_logs: false, daily_tokens: 200000 };
				await load();
			}
		});
</script>

<section class="card" id="ai">
	<div class="row">
		<h2>AI assistant</h2>
		{#if info}
			<StatusBadge
				label={!info.enabled ? 'Off' : info.provider ? 'On' : 'Not set up'}
				ok={info.enabled && info.provider ? true : null}
			/>
		{/if}
	</div>
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	<p class="muted">
		Works with any provider that has an OpenAI-compatible API, with your own key. A question you ask is sent
		there with facts about your apps: names, domains, settings, metrics and error messages, which can quote a
		line that an app printed. Secrets Keelhost stores are removed first. The AI can only propose plans; you approve each one.
	</p>
	{#if info?.provider}
		<div class="row">
			<p class="muted">
				{info.tokens_today.toLocaleString()} of {info.provider.daily_tokens.toLocaleString()} tokens used today
				(UTC).
			</p>
			<div class="flex gap-2 flex-wrap">
				<button onclick={test} disabled={busy || !info.enabled}>Test</button>
				<button onclick={() => toggle(!info?.enabled)} disabled={busy}>
					{info.enabled ? 'Turn off' : 'Turn on'}
				</button>
				<button class="danger" onclick={remove} disabled={busy}>Remove</button>
			</div>
		</div>
	{:else if info}
		<div class="row">
			<p class="muted">
				{info.enabled
					? 'AI apps that you connect over MCP can use this server within the rights of their API token.'
					: 'AI features were turned off, also for AI apps connected over MCP.'}
			</p>
			<button onclick={() => toggle(!info?.enabled)} disabled={busy}>
				{info.enabled ? 'Turn AI off' : 'Turn on'}
			</button>
		</div>
	{/if}
	<form class="card" onsubmit={save}>
		<label>
			API address <input bind:value={form.base_url} placeholder="https://api.example.com/v1" required />
		</label>
		<label>Model <input bind:value={form.model} autocomplete="off" required /></label>
		<label>
			API key
			<input
				type="password"
				bind:value={form.api_key}
				autocomplete="off"
				placeholder={info?.provider ? 'Stored; leave empty to keep it' : ''}
				required={!info?.provider}
			/>
		</label>
		<label>
			Tokens per day, at most
			<input type="number" min="10000" max="100000000" step="1000" bind:value={form.daily_tokens} required />
		</label>
		<label><input type="checkbox" bind:checked={form.share_logs} /> Let the AI read app and build logs</label>
		<p class="muted">
			Logs help to find a cause, but can hold private data of your visitors. Known secrets, e-mail and IP
			addresses are removed; other private data may get through.
		</p>
		<button type="submit" disabled={busy}>{info?.provider ? 'Save changes' : 'Save provider'}</button>
	</form>
</section>
