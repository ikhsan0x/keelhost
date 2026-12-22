<script lang="ts">
	import { untrack } from 'svelte';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';
	import { toasts } from '#lib/toast.svelte.ts';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { download, upload, join, parents, MAX_TEXT } from '#lib/files.ts';
	import { type Workspace, parent } from './workspace.svelte.ts';
	import Folder from '@lucide/svelte/icons/folder';
	import FolderOpen from '@lucide/svelte/icons/folder-open';
	import FileCode from '@lucide/svelte/icons/file-code';
	import File from '@lucide/svelte/icons/file';
	import FilePlus from '@lucide/svelte/icons/file-plus';
	import FolderPlus from '@lucide/svelte/icons/folder-plus';
	import Upload from '@lucide/svelte/icons/upload';
	import Refresh from '@lucide/svelte/icons/refresh-cw';
	import More from '@lucide/svelte/icons/ellipsis';
	import X from '@lucide/svelte/icons/x';
	let { ws, folder = $bindable() }: { ws: Workspace; folder: string } = $props();
	type Entry = Schemas['FileEntryView'];
	let tree = $state<Record<string, Schemas['FileList']>>({});
	let expanded = $state<string[]>([]);
	let search = $state(''),
		hidden = $state(false),
		menu = $state<string | null>(null);
	let picker: HTMLInputElement;
	const revisions = new Map<string, number>();
	async function list(dir: string, offset = 0) {
		const revision = (revisions.get(dir) ?? 0) + 1;
		revisions.set(dir, revision);
		const { data, error } = await api.GET('/api/apps/{slug}/files', {
			params: { path: { slug: ws.slug }, query: { path: dir, offset } }
		});
		if (revisions.get(dir) !== revision) return;
		if (!data) {
			toasts.error(message(error));
			return;
		}
		const key = '/' + dir;
		tree[key] = {
			...data,
			entries: offset ? [...(tree[key]?.entries ?? []), ...data.entries] : data.entries
		};
	}
	function refresh() {
		void list('');
		for (const path of expanded) void list(path);
	}
	$effect(() => {
		void ws.refresh;
		untrack(refresh);
	});
	$effect(() => {
		const path = parent(ws.active.path);
		folder = path;
		untrack(() => expandParents(path));
	});
	function expandParents(path: string) {
		for (const { path: dir } of parents(path)) {
			if (!expanded.includes(dir)) {
				expanded.push(dir);
				void list(dir);
			}
		}
	}
	function toggle(path: string) {
		if (expanded.includes(path)) {
			expanded = expanded.filter((p) => p !== path && !p.startsWith(path + '/'));
			folder = parent(path);
		} else {
			expanded.push(path);
			void list(path);
			folder = path;
		}
	}
	function visible(dir: string, entry: Entry): boolean {
		if (!hidden && entry.name.startsWith('.')) return false;
		if (!search || entry.name.toLowerCase().includes(search.toLowerCase())) return true;
		const path = join(dir, entry.name);
		return entry.kind === 'dir' && !!tree['/' + path]?.entries.some((e) => visible(path, e));
	}
	async function remove(path: string, dir: boolean) {
		menu = null;
		if (ws.includes(path)) return toasts.info('Close the affected tabs before deleting.');
		if (
			!(await confirmAction({
				title: 'Delete ' + path + '?',
				body: dir ? 'This also removes all contents.' : 'This cannot be undone.',
				action: 'Delete',
				danger: true,
				typeToConfirm: dir ? path : undefined
			}))
		)
			return;
		await ws.task(async () => {
			await perform(
				() =>
					api.DELETE('/api/apps/{slug}/files', {
						params: { path: { slug: ws.slug }, query: { path, recursive: dir } }
					}),
				'Deleted ' + path
			);
			expanded = expanded.filter((p) => p !== path && !p.startsWith(path + '/'));
			folder = parent(path);
			ws.refresh++;
		});
	}
	async function send() {
		const files = Array.from(picker.files ?? []);
		picker.value = '';
		const dir = folder;
		await ws.task(async () => {
			for (const file of files) {
				const path = join(dir, file.name);
				if (ws.includes(path)) {
					toasts.info('Close ' + path + ' before replacing it.');
					continue;
				}
				const taken = tree['/' + dir]?.entries.some((e) => e.name === file.name) ?? false;
				if (
					taken &&
					!(await confirmAction({
						title: 'Replace ' + path + '?',
						body: 'The old contents will be lost.',
						action: 'Replace',
						danger: true
					}))
				)
					continue;
				await upload(ws.slug, path, file, taken);
			}
			ws.refresh++;
		});
	}
	export function reveal(path: string) {
		expandParents(path);
		search = '';
		if (path.split('/').some((p) => p.startsWith('.'))) hidden = true;
	}
	export function pick() {
		picker.click();
	}
</script>

{#snippet branch(dir: string)}
	{@const data = tree['/' + dir]}
	{#each data?.entries ?? [] as entry (entry.name)}
		{@const path = join(dir, entry.name)}
		{@const isDir = entry.kind === 'dir'}
		{@const file = entry.kind === 'file'}
		{@const open = expanded.includes(path) || !!search}
		{#if visible(dir, entry)}
			<div
				class="flex items-center rounded-lg hover:bg-canvas"
				class:bg-emerald-50={ws.active.path === path || folder === path}
			>
				<button
					class="plain min-w-0 flex-1 justify-start text-left text-ink py-2"
					title={path}
					disabled={(!file && !isDir) || ws.busy}
					oncontextmenu={(e) => {
						e.preventDefault();
						menu = path;
					}}
					onclick={() => {
						menu = null;
						if (isDir) toggle(path);
						else if (entry.size > MAX_TEXT) void download(ws.slug, path, entry.name, entry.size);
						else void ws.open(path);
					}}
				>
					{#if isDir}{#if open}<FolderOpen size={16} class="text-brand" />{:else}<Folder
								size={16}
								class="text-brand"
							/>{/if}
					{:else if file && entry.size <= MAX_TEXT}<FileCode size={16} class="text-muted" />{:else}<File
							size={16}
						/>{/if}
					<span class="truncate">{entry.name}</span>
				</button>
				<button
					class="plain"
					aria-label={'Actions for ' + entry.name}
					onclick={() => (menu = menu === path ? null : path)}
				>
					<More size={16} />
				</button>
			</div>
			{#if menu === path}
				<div class="flex flex-wrap gap-1 bg-canvas rounded-lg p-1">
					{#if file}<button class="plain" onclick={() => download(ws.slug, path, entry.name, entry.size)}>
							Download
						</button>{/if}
					<button
						class="plain"
						disabled={ws.busy}
						onclick={() => {
							menu = null;
							ws.prompt = { kind: 'Rename', path };
						}}
					>
						Rename
					</button>
					<button class="plain text-red-700" disabled={ws.busy} onclick={() => remove(path, isDir)}>
						Delete
					</button>
				</div>
			{/if}
			{#if isDir && open}<div class="pl-3 ml-2 border-l border-line">{@render branch(path)}</div>{/if}
		{/if}
	{/each}
	{#if data?.next != null}<button class="plain" onclick={() => list(dir, data.next!)}>
			More files…
		</button>{/if}
	{#if data?.incomplete}<p class="muted">Some entries cannot be shown.</p>{/if}
{/snippet}
<div class="p-3 border-b border-line stack gap-2">
	<div class="row">
		<strong class="text-xs tracking-widest uppercase text-muted">Explorer</strong>
		<button class="plain" aria-label="Hide explorer" onclick={() => (ws.sidebar = false)}>
			<X size={16} />
		</button>
	</div>
	<div class="flex gap-2">
		<button
			class="plain"
			title="New file"
			aria-label="New file"
			onclick={() => (ws.prompt = { kind: 'New file', path: folder })}
		>
			<FilePlus size={17} />
		</button>
		<button
			class="plain"
			title="New folder"
			aria-label="New folder"
			onclick={() => (ws.prompt = { kind: 'New folder', path: folder })}
		>
			<FolderPlus size={17} />
		</button>
		<button class="plain" title="Upload" aria-label="Upload" onclick={pick}><Upload size={17} /></button>
		<button class="plain" title="Refresh" aria-label="Refresh" onclick={refresh}>
			<Refresh size={16} />
		</button>
		<input bind:this={picker} hidden multiple type="file" onchange={send} />
	</div>
	<input
		type="search"
		placeholder="Filter loaded files"
		aria-label="Filter loaded files"
		bind:value={search}
	/>
	<label><input type="checkbox" bind:checked={hidden} />Show hidden files</label>
	<button
		class="plain break-all justify-start"
		onclick={() => {
			folder = '';
			expanded = [];
			search = '';
		}}
	>
		/{folder}
	</button>
</div>
<div class="p-2 overflow-auto flex-1">{@render branch('')}</div>
