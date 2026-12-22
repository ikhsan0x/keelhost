<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import { goto } from '$app/navigation';
	import { folderLink } from '#lib/files.ts';
	import FileEditor from '#lib/components/app/FileEditor.svelte';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';
	const slug = $derived(page.params.slug!);
	const path = $derived(page.url.searchParams.get('path') ?? '');
	const name = $derived(path.slice(path.lastIndexOf('/') + 1));
	const folder = $derived(path.slice(0, Math.max(0, path.lastIndexOf('/'))));
	const back = $derived(resolve('/apps/[slug]', { slug }) + folderLink(folder));
	let initialFolder = $state('');
	let file = $state<Schemas['TextFile'] & { name: string }>();
	let error = $state('');
	onMount(() => {
		initialFolder = folder;
		file = undefined;
		error = '';
		if (!name) {
			error = 'Select a text file in the file manager.';
			return;
		}
		let stopped = false;
		void api
			.GET('/api/apps/{slug}/files/text', { params: { path: { slug }, query: { path } } })
			.then(({ data, error: err }) => {
				if (stopped) return;
				if (data) file = { ...data, name };
				else error = message(err);
			});
		return () => {
			stopped = true;
		};
	});
</script>

<svelte:head><title>{name} · {slug} · Keelhost</title></svelte:head>
{#if file}
	{#key file}
		<FileEditor full {file} {slug} folder={initialFolder} onclose={() => goto(back)} />
	{/key}
{:else}
	<section class="card m-6">
		<a href={back}>Back to files</a>
		{#if error}<p role="alert" class="error">{error}</p>{:else}<p role="status">Loading file…</p>{/if}
	</section>
{/if}
