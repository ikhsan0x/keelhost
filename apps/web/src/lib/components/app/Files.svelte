<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import { resolve } from '$app/paths';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	import FileEditor from '#lib/components/app/FileEditor.svelte';
	import PathDialog from '#lib/components/app/PathDialog.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { download, folderLink, join, MAX_TEXT, parents, upload } from '#lib/files.ts';
	import { bytes } from '#lib/format.ts';
	import { api, message, when, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import { toasts } from '#lib/toast.svelte.ts';
	import Download from '@lucide/svelte/icons/download';
	import File from '@lucide/svelte/icons/file';
	import FilePlus from '@lucide/svelte/icons/file-plus';
	import Folder from '@lucide/svelte/icons/folder';
	import FolderPlus from '@lucide/svelte/icons/folder-plus';
	import Pencil from '@lucide/svelte/icons/pencil';
	import Trash2 from '@lucide/svelte/icons/trash-2';
	import Upload from '@lucide/svelte/icons/upload';

	type Entry = Schemas['FileEntryView'];
	type Dialog =
		| { kind: 'folder' }
		| { kind: 'edit'; file?: Schemas['TextFile'] & { name: string } }
		| { kind: 'rename'; entry: Entry };

	let { slug, volume, folder }: { slug: string; volume?: Schemas['VolumeView'] | null; folder: string } =
		$props();

	let entries = $state<Entry[]>([]);
	let next = $state<number | null>(null);
	let incomplete = $state(false);
	let error = $state('');
	let loading = $state(true);
	let dialog = $state<Dialog | null>(null);
	let dragging = $state(false);
	let progress = $state('');
	let picker = $state<HTMLInputElement>();
	const hasVolume = $derived(!!volume);

	let generation = 0;
	/** Loads the folder from the start, or the page at `offset`. */
	async function load(path: string, offset = 0) {
		const request = ++generation;
		const { data, error: err } = await api.GET('/api/apps/{slug}/files', {
			params: { path: { slug }, query: { path, offset } }
		});
		if (request !== generation) return;
		loading = false;
		error = data ? '' : message(err);
		if (!data) return;
		entries = offset ? [...entries, ...data.entries] : data.entries;
		next = data.next ?? null;
		incomplete = data.incomplete;
	}

	$effect(() => {
		if (!hasVolume) return;
		entries = [];
		next = null;
		incomplete = false;
		error = '';
		loading = true;
		void load(folder);
		return () => {
			generation++;
		};
	});

	const params = () => ({ params: { path: { slug } } });

	async function open(entry: Entry) {
		const path = join(folder, entry.name);
		if (entry.size > MAX_TEXT) return download(slug, path, entry.name, entry.size);
		const { data, error: err } = await api.GET('/api/apps/{slug}/files/text', {
			params: { path: { slug }, query: { path } }
		});
		if (data) dialog = { kind: 'edit', file: { ...data, name: entry.name } };
		else toasts.error(message(err));
	}

	async function send(files: globalThis.File[]) {
		const target = folder;
		for (const [i, file] of files.entries()) {
			const taken = entries.some((e) => e.name === file.name);
			if (taken) {
				const ok = await confirmAction({
					title: `Replace ${file.name}?`,
					body: 'This folder already has a file with that name. Its contents are lost.',
					action: 'Replace',
					danger: true
				});
				if (!ok) continue;
			}
			progress = `Uploading ${file.name} (${i + 1} of ${files.length})…`;
			await upload(slug, join(target, file.name), file, taken);
			progress = '';
		}
		if (target === folder) await load(folder);
	}

	function onpick() {
		const files = [...(picker?.files ?? [])];
		// The same file can be picked again afterwards.
		if (picker) picker.value = '';
		if (files.length) void send(files);
	}

	function ondrop(e: DragEvent) {
		e.preventDefault();
		dragging = false;
		if (progress) return;
		const items = [...(e.dataTransfer?.items ?? [])].filter((i) => i.kind === 'file');
		const files = items.filter((i) => !i.webkitGetAsEntry()?.isDirectory).map((i) => i.getAsFile());
		if (files.length < items.length)
			toasts.info('Folders cannot be uploaded. Drop the files in them instead.');
		const found = files.filter((f) => f !== null);
		if (found.length) void send(found);
	}

	function ondragover(e: DragEvent) {
		if (!e.dataTransfer?.types.includes('Files')) return;
		e.preventDefault();
		dragging = true;
	}

	function ondragleave(e: DragEvent & { currentTarget: HTMLElement }) {
		if (!e.currentTarget.contains(e.relatedTarget as Node | null)) dragging = false;
	}

	async function makeFolder(name: string) {
		const body = { path: join(folder, name) };
		const made = await perform(
			() => api.POST('/api/apps/{slug}/files/folder', { ...params(), body }),
			`Folder ${name} created.`
		);
		if (made) await load(folder);
		return !!made;
	}

	async function rename(from: string, to: string) {
		const body = { from, to };
		const moved = await perform(
			() => api.POST('/api/apps/{slug}/files/rename', { ...params(), body }),
			`Renamed to ${to}.`
		);
		if (moved) await load(folder);
		return !!moved;
	}

	async function remove(entry: Entry) {
		const dir = entry.kind === 'dir';
		const ok = await confirmAction({
			title: `Delete ${entry.name}?`,
			body: dir
				? 'The folder and everything in it are deleted. This cannot be undone.'
				: 'The file is deleted. This cannot be undone.',
			action: dir ? 'Delete folder' : 'Delete file',
			danger: true,
			typeToConfirm: dir ? entry.name : undefined
		});
		if (!ok) return;
		const query = { path: join(folder, entry.name), recursive: dir };
		await perform(
			() => api.DELETE('/api/apps/{slug}/files', { params: { path: { slug }, query } }),
			`${entry.name} deleted.`
		);
		// Also after a failure: part of a large folder may be gone.
		await load(folder);
	}
</script>

{#if !volume}
	<section class="card max-w-xl">
		<h2>No volume</h2>
		<p class="muted">
			The file manager shows the files on the app's volume, and this app has none. Everything else it writes
			is lost when it is redeployed.
		</p>
		<a class="button justify-self-start" href="?tab=storage">Add a volume</a>
	</section>
{:else}
	<section
		class={['card', dragging && 'outline-2 outline-dashed outline-brand']}
		aria-label="Files"
		{ondragover}
		{ondragleave}
		{ondrop}
	>
		<div class="row">
			<nav aria-label="Folder" class="flex flex-wrap items-center gap-x-1.5 gap-y-1 min-w-0">
				<a href={folderLink('')} aria-current={folder ? undefined : 'page'}><code>{volume.path}</code></a>
				{#each parents(folder) as part (part.path)}
					<span class="text-muted" aria-hidden="true">/</span>
					<a
						class="break-all"
						href={folderLink(part.path)}
						aria-current={part.path === folder ? 'page' : undefined}
					>
						{part.name}
					</a>
				{/each}
			</nav>
			<div class="flex flex-wrap gap-2">
				<button onclick={() => (dialog = { kind: 'folder' })}><FolderPlus size={16} />New folder</button>
				<button onclick={() => (dialog = { kind: 'edit' })}><FilePlus size={16} />New file</button>
				<button class="primary" disabled={!!progress} onclick={() => picker?.click()}>
					<Upload size={16} />Upload
				</button>
				<input
					bind:this={picker}
					type="file"
					multiple
					hidden
					aria-label="Files to upload"
					onchange={onpick}
				/>
			</div>
		</div>
		<p class="muted" role="status">
			{progress ||
				'Click a text file to edit here, or use the arrow to edit in a new tab. Drop files to upload (100 MiB each). Changes apply immediately.'}
		</p>
		{#if error}
			<p class="error" role="alert">{error}</p>
			{#if volume.mounted !== true}<p class="muted">A new volume is created on the next deploy.</p>{/if}
		{:else if loading}<div class="placeholder" role="status">Loading files…</div>
		{:else if !entries.length}<p class="muted py-6 text-center">This folder is empty.</p>
		{:else}
			<div class="sheet">
				<Paged
					items={entries}
					label="Files"
					reset={folder}
					more={next !== null ? () => load(folder, next!) : undefined}
				>
					{#snippet children(rows)}
						<table class="responsive">
							<thead>
								<tr>
									<th>Name</th><th>Size</th><th>Changed</th><th><span class="sr-only">Actions</span></th>
								</tr>
							</thead>
							<tbody>
								{#each rows as entry (entry.name)}
									{@const path = join(folder, entry.name)}
									<tr>
										<td data-label="Name">
											<span class="flex items-center gap-2.5 min-w-0">
												{#if entry.kind === 'dir'}
													<Folder size={17} class="text-brand" /><a href={folderLink(path)}>{entry.name}</a>
												{:else if entry.kind === 'file'}
													<File size={17} class="text-muted" />
													<button
														class="plain p-0 text-left text-ink break-all"
														title={entry.size <= MAX_TEXT ? 'Edit in dialog' : 'Download'}
														onclick={() => open(entry)}
													>
														{entry.name}
													</button>
												{:else}
													<File size={17} class="text-muted" />
													<span class="break-all">{entry.name}</span>
													<small class="text-muted whitespace-nowrap">
														{entry.kind === 'symlink' ? 'link, not followed' : 'special file'}
													</small>
												{/if}
											</span>
										</td>
										<td data-label="Size" class="whitespace-nowrap">
											{entry.kind === 'file' ? bytes(entry.size) : ''}
										</td>
										<td data-label="Changed" class="whitespace-nowrap">{when(entry.modified)}</td>
										<td data-label="Actions" class="md:w-px">
											<div class="flex flex-wrap md:flex-nowrap md:justify-end gap-2">
												{#if entry.kind === 'file'}
													{#if entry.size <= MAX_TEXT}
														<a
															class="plain inline-flex gap-1 items-center rounded-lg hover:bg-emerald-50"
															href={resolve('/apps/[slug]/editor', { slug }) +
																'?path=' +
																encodeURIComponent(path)}
															target="_blank"
															rel="noopener noreferrer"
															aria-label={'Edit ' + entry.name + ' in new tab'}
															title="Edit in new tab"
														>
															<ExternalLink size={17} /><span
																class="hidden lg:inline text-xs whitespace-nowrap"
															>
																New tab
															</span>
														</a>
													{/if}
													<button
														class="plain"
														aria-label={`Download ${entry.name}`}
														title="Download"
														onclick={() => download(slug, path, entry.name, entry.size)}
													>
														<Download size={17} />
													</button>
												{/if}
												<button
													class="plain"
													aria-label={`Rename ${entry.name}`}
													title="Rename or move"
													onclick={() => (dialog = { kind: 'rename', entry })}
												>
													<Pencil size={17} />
												</button>
												<button
													class="plain text-red-700"
													aria-label={`Delete ${entry.name}`}
													title="Delete"
													onclick={() => remove(entry)}
												>
													<Trash2 size={17} />
												</button>
											</div>
										</td>
									</tr>
								{/each}
							</tbody>
						</table>
					{/snippet}
				</Paged>
			</div>
		{/if}
		{#if incomplete}
			<p class="muted">Some entries are not shown: their names are unusual, or the folder holds too many.</p>
		{/if}
	</section>
{/if}

{#if dialog?.kind === 'folder'}
	<PathDialog
		title="New folder"
		label="Name"
		action="Create folder"
		onsave={makeFolder}
		onclose={() => (dialog = null)}
	/>
{:else if dialog?.kind === 'rename'}
	{@const from = join(folder, dialog.entry.name)}
	<PathDialog
		title="Rename or move"
		label="Path in the volume"
		hint="Change the folder in the path to move it. A file that is already there is never replaced."
		action="Rename"
		initial={from}
		onsave={(to) => rename(from, to)}
		onclose={() => (dialog = null)}
	/>
{:else if dialog?.kind === 'edit'}
	<FileEditor
		{slug}
		{folder}
		file={dialog.file}
		onsaved={() => load(folder)}
		onclose={() => (dialog = null)}
	/>
{/if}
