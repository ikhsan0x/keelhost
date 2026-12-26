<script lang="ts">
	import AutoDeploy from '#lib/components/app/AutoDeploy.svelte';
	import GitAccess from '#lib/components/app/GitAccess.svelte';
	import LimitFields from '#lib/components/app/LimitFields.svelte';
	import SourceFields from '#lib/components/app/SourceFields.svelte';
	import WebProtection from '#lib/components/app/WebProtection.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { sourceBody, sourceForm, splitDomains } from '#lib/source.ts';
	import { untrack } from 'svelte';

	let { app, onchange }: { app: Schemas['AppDetail']; onchange: () => Promise<void> } = $props();
	// The page polls while a job runs, so these start from the app once and
	// are not overwritten while the user types.
	const formOf = (a: Schemas['AppDetail']) =>
		a.source.kind === 'template' ? null : sourceForm(a.source, a.internal_port);
	/** Null for a template, whose source is fixed. */
	let source = $state(untrack(() => formOf(app)));
	let limits = $state(untrack(() => ({ ...app.limits })));
	let domains = $state(untrack(() => app.domains.join('\n')));
	let busy = $state(false);
	const path = $derived({ params: { path: { slug: app.slug } } });

	async function saveDomains(e: SubmitEvent) {
		e.preventDefault();
		const next = splitDomains(domains.toLowerCase());
		const dropped = app.domains.filter((d) => !next.includes(d));
		if (dropped.length) {
			const ok = await confirmAction({
				title: 'Stop serving a domain?',
				body: `${dropped.join(', ')} will no longer reach ${app.slug}. Its DNS records are not deleted.`,
				action: 'Save domains',
				danger: true
			});
			if (!ok) return;
		}
		busy = true;
		const saved = await perform(
			() => api.PUT('/api/apps/{slug}/domains', { ...path, body: { domains: next } }),
			app.live ? 'Domains saved. DNS and routing are being updated.' : 'Domains saved. Deploy to use them.'
		);
		if (saved) {
			await onchange();
			domains = app.domains.join('\n');
		}
		busy = false;
	}

	async function saveSettings(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const from = source ? sourceBody(source) : { source: app.source, internal_port: null };
		const body = { ...from, limits };
		const saved = await perform(
			() => api.PUT('/api/apps/{slug}', { ...path, body }),
			'Settings saved. Deploy to apply them.'
		);
		if (saved) {
			await onchange();
			source = formOf(app);
			limits = { ...app.limits };
		}
		busy = false;
	}
</script>

<div class="split">
	<section class="card">
		<h2>{source ? 'Source and limits' : 'Limits'}</h2>
		<form class="stack" onsubmit={saveSettings}>
			{#if source}<SourceFields bind:form={source} />{/if}
			<LimitFields bind:limits />
			<p class="muted">The running version keeps its settings until the next deploy.</p>
			<button type="submit" disabled={busy}>Save settings</button>
		</form>
	</section>
	<div class="grid gap-4 content-start">
		<section class="card">
			<h2>Domains</h2>
			<form class="stack" onsubmit={saveDomains}>
				<label>One per line <textarea bind:value={domains} rows="5" spellcheck="false" required></textarea></label>
				<p class="muted">
					Applied right away, without a new deployment.
					{#if !source}
						Before you replace the address of the site, change both addresses in WordPress under Settings, General.
					{/if}
				</p>
				<button type="submit" disabled={busy}>Save domains</button>
			</form>
		</section>
		<WebProtection slug={app.slug} protection={app.web_protection} {onchange} />
		{#if app.source.kind === 'git_dockerfile' || app.source.kind === 'static_site'}
			<GitAccess slug={app.slug} access={app.git_access} {onchange} />
		{/if}
		{#if app.auto_deploy && 'url' in app.source}
			<AutoDeploy slug={app.slug} repository={app.source.url} auto={app.auto_deploy} {onchange} />
		{/if}
	</div>
</div>
