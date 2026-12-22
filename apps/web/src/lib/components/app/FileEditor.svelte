<script lang="ts">
	import { beforeNavigate, replaceState } from '$app/navigation';
	import { page } from '$app/state';
	import { resolve } from '$app/paths';
	import { onMount, untrack, tick } from 'svelte';
	import Modal from '#lib/components/Modal.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { toasts } from '#lib/toast.svelte.ts';
	import { join, parents } from '#lib/files.ts';
	import { type Schemas } from '#lib/panel.svelte.ts';
	import { BufferTab, Workspace, basename, parent } from '#lib/editor/workspace.svelte.ts';
	import Explorer from '#lib/editor/Explorer.svelte';
	import Toolbar from '#lib/editor/Toolbar.svelte';
	import Dialogs from '#lib/editor/Dialogs.svelte';
	import { preferenceKey } from '#lib/editor/preferences.ts';
	import X from '@lucide/svelte/icons/x';
	import Plus from '@lucide/svelte/icons/plus';
	import ExternalLink from '@lucide/svelte/icons/external-link';
	let {
		slug,
		folder,
		file,
		full = false,
		onsaved,
		onclose
	}: {
		slug: string;
		folder: string;
		file?: Schemas['TextFile'] & { name: string };
		full?: boolean;
		onsaved?: () => void;
		onclose: () => void;
	} = $props();
	const link = (path: string) =>
		resolve('/apps/[slug]/editor', { slug }) + '?path=' + encodeURIComponent(path);
	const ws = untrack(
		() =>
			new Workspace(
				slug,
				new BufferTab(join(folder, file?.name ?? ''), file),
				(path) => {
					if (full) void replaceState(link(path), page.state);
					else {
						onsaved?.();
						onclose();
					}
				},
				onclose
			)
	);
	const tab = $derived(ws.active);
	let explorer = $state<Explorer>();
	let directory = $state(untrack(() => folder));
	let host: HTMLDivElement;
	let failed = $state(false);
	let systemDark = $state(false);
	let width = $state(260);
	let name = $state('');
	let form = $state<HTMLFormElement>();
	let tabs = $state<HTMLDivElement>();
	const dirty = $derived(file ? ws.dirty : !!(name || tab.text));
	const bytes = $derived(new TextEncoder().encode(tab.content).length);
	const dark = $derived(ws.prefs.theme === 'system' ? systemDark : ws.prefs.theme === 'dark');
	let leaving = false;
	function resize(e: PointerEvent) {
		if (e.currentTarget instanceof HTMLElement && e.currentTarget.hasPointerCapture(e.pointerId))
			width = Math.max(200, Math.min(420, e.clientX));
	}
	onMount(() => {
		const desktop = matchMedia('(min-width:768px)');
		const resizeSidebar = () => (ws.sidebar = full && desktop.matches);
		resizeSidebar();
		desktop.addEventListener('change', resizeSidebar);
		const colors = matchMedia('(prefers-color-scheme:dark)');
		const update = () => (systemDark = colors.matches);
		update();
		colors.addEventListener('change', update);
		let disposed = false;
		void import('#lib/code-editor.ts')
			.then((mod) => {
				if (disposed) return;
				ws.library = mod;
				ws.editor = mod.mountEditor(
					host,
					tab.text,
					(t) => (ws.active.text = t),
					(line, col) => {
						ws.line = line;
						ws.column = col;
					},
					(n) => (ws.matches = n)
				);
			})
			.catch(() => {
				if (!disposed) failed = true;
			});
		return () => {
			disposed = true;
			desktop.removeEventListener('change', resizeSidebar);
			colors.removeEventListener('change', update);
			ws.editor?.destroy();
		};
	});
	$effect(() => {
		const serialized = JSON.stringify(ws.prefs);
		try {
			localStorage.setItem(preferenceKey, serialized);
		} catch {
			/* storage unavailable */
		}
	});
	$effect(() => {
		if (!file) tab.path = join(folder, name);
	});
	$effect(() => {
		const view = ws.editor;
		if (!view) return;
		void tab;
		void ws.revision;
		const language = ws.language;
		let stopped = false;
		void view
			.load(language)
			.then((ext) => {
				if (!stopped) view.setMode(ext);
			})
			.catch(() => {
				if (!stopped) {
					view.setMode([]);
					toasts.info('Highlighting unavailable. Editing as plain text.');
				}
			});
		return () => {
			stopped = true;
		};
	});
	$effect(() => {
		void tab;
		void ws.revision;
		const prefs = $state.snapshot(ws.prefs);
		ws.editor?.configure(prefs, ws.busy, dark);
	});
	$effect(() => {
		void tab;
		void ws.revision;
		if (full)
			void tick().then(() =>
				tabs?.querySelector('[aria-selected=true]')?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
			);
	});
	async function mayClose() {
		if (ws.busy) return false;
		if (!dirty) return true;
		return confirmAction({
			title: 'Discard your changes?',
			body: 'Unsaved edits will be lost.',
			action: 'Discard changes',
			danger: true
		});
	}
	async function back() {
		if (await mayClose()) {
			leaving = true;
			onclose();
		}
	}
	beforeNavigate(({ cancel, willUnload }) => {
		if (leaving || !dirty) return;
		if (willUnload || !window.confirm('Discard unsaved changes?')) cancel();
	});
	async function prepareFull() {
		if (
			ws.busy ||
			!(await confirmAction({
				title: 'Save before opening?',
				body: 'Save your changes to enable the full editor link.',
				action: 'Save'
			}))
		)
			return;
		await ws.save();
		if (!ws.dirty) onsaved?.();
	}
	async function submit(e: SubmitEvent) {
		e.preventDefault();
		if (ws.busy || !ws.editor) return;
		await ws.save();
		if (!ws.dirty) {
			onsaved?.();
			onclose();
		}
	}
	function pick() {
		explorer?.pick();
	}
	function openFolder(path: string) {
		ws.sidebar = true;
		directory = path;
		explorer?.reveal(path);
	}
</script>

{#snippet field()}
	{#if failed}<p role="alert" class="error">Cannot load editor. Reload the page to try again.</p>
	{:else if !ws.editor}<p role="status">Loading editor…</p>{/if}
	<div class={['min-w-0 overflow-hidden', full ? 'flex-1 min-h-0' : 'h-[50dvh]']} bind:this={host}></div>
{/snippet}
{#if full}
	<div class="flex flex-col flex-1 min-h-0 bg-white">
		<Toolbar {ws} {full} folder={directory} save={() => ws.save()} {back} {pick} />
		<div class="flex flex-1 min-h-0">
			{#if ws.sidebar && !ws.focus}
				<button
					class="fixed inset-0 z-30 rounded-none bg-black/40 md:hidden"
					aria-label="Close explorer"
					onclick={() => (ws.sidebar = false)}
				></button>
			{/if}
			<aside
				class={[
					'bg-white border-r border-line shrink-0 max-md:fixed max-md:inset-y-0 max-md:z-40 max-md:max-w-[90vw] flex-col',
					ws.sidebar && !ws.focus ? 'flex' : 'hidden'
				]}
				style:width={width + 'px'}
			>
				<Explorer {ws} bind:this={explorer} bind:folder={directory} />
			</aside>
			{#if ws.sidebar && !ws.focus}
				<div
					role="separator"
					aria-label="Resize explorer"
					aria-orientation="vertical"
					class="hidden md:block w-1 shrink-0 hover:bg-brand cursor-col-resize touch-none"
					onpointerdown={(e) => e.currentTarget.setPointerCapture(e.pointerId)}
					onpointermove={resize}
				></div>
			{/if}
			<div class="min-w-0 flex flex-1 flex-col">
				{#if !ws.focus}
					<div
						class="flex items-stretch overflow-x-auto bg-canvas border-b border-line"
						bind:this={tabs}
						role="tablist"
						aria-label="Open files"
					>
						{#each ws.tabs as item (item)}
							<div
								class={[
									'flex items-center shrink-0 px-2 gap-1 border-r border-line border-t-2',
									item === tab ? 'bg-white border-t-brand' : 'border-t-transparent'
								]}
							>
								<button
									role="tab"
									aria-selected={item === tab}
									title={item.path}
									class="plain text-ink py-2.5"
									disabled={ws.busy}
									onclick={() => ws.activate(item)}
								>
									{#if item.dirty}<span class="text-brand" aria-label="Modified">●</span>{/if}
									<span class="truncate max-w-48">{basename(item.path)}</span>
								</button>
								<button
									class="plain text-muted"
									aria-label={'Close ' + item.path}
									onclick={() => ws.close([item])}
								>
									<X size={14} />
								</button>
							</div>
						{/each}
						<button
							class="plain mx-2"
							aria-label="New tab"
							disabled={ws.busy}
							onclick={() => (ws.prompt = { kind: 'New file', path: directory })}
						>
							<Plus size={16} />
						</button>
					</div>
					<nav
						aria-label="Current file"
						class="flex gap-2 items-center overflow-x-auto whitespace-nowrap px-3 py-1 text-xs"
					>
						<button class="plain text-xs" onclick={() => openFolder('')}>{slug}</button>
						{#each parents(parent(tab.path)) as part}<span>/</span><button
								class="plain text-xs"
								onclick={() => openFolder(part.path)}
							>
								{part.name}
							</button>{/each}
						<span>/</span><span class="font-medium">{basename(tab.path)}</span>
					</nav>
				{/if}
				{@render field()}
			</div>
		</div>
		<footer class="flex gap-x-4 gap-y-1 flex-wrap items-center px-3 py-1.5 text-xs bg-forest text-white">
			<span role="status" class="mr-auto">{tab.dirty ? 'Unsaved changes' : 'No unsaved changes'}</span>
			<span>{bytes.toLocaleString()} B</span>
			<select aria-label="Language" class="compact" bind:value={tab.mode}>
				<option value="">Auto · {ws.library?.languageFor(tab.path) ?? 'text'}</option>
				{#each ws.library?.modes ?? [] as mode}<option value={mode}>{mode}</option>{/each}
			</select>
			<span>UTF-8</span>
			<select aria-label="Line endings" class="compact" disabled={ws.busy} bind:value={tab.crlf}>
				<option value={false}>LF</option><option value={true}>CRLF</option>
			</select>
			<button class="plain text-white text-xs" onclick={() => (ws.settings = true)}>
				{ws.prefs.tabs ? 'Tabs' : 'Spaces'}: {ws.prefs.size}
			</button>
			<button class="plain text-white text-xs" onclick={() => ws.editor?.command('Go to line')}>
				Ln {ws.line}, Col {ws.column}
			</button>
		</footer>
	</div>
{:else}
	<Modal title={file?.name ?? 'New text file'} wide {mayClose} {onclose}>
		<form bind:this={form} class="stack min-w-0 grid-cols-1" onsubmit={submit}>
			{#if !file}<label>
					Name<input
						bind:value={name}
						placeholder="config.yml"
						autocomplete="off"
						autocapitalize="off"
						spellcheck="false"
						required
						disabled={ws.busy}
					/>
				</label>{/if}
			<div class="min-w-0 overflow-hidden rounded-xl border border-line">
				<Toolbar {ws} {full} {folder} save={() => form?.requestSubmit()} {back} {pick} />
				{@render field()}
			</div>
			<div class="modal-actions">
				{#if file}
					{#if dirty}<button class="mr-auto" type="button" onclick={prepareFull}>Open full editor</button>
					{:else}<a class="button mr-auto" href={link(tab.path)} target="_blank" rel="noopener noreferrer">
							<ExternalLink size={15} />Open full editor
						</a>{/if}
				{/if}
				<button type="button" onclick={back}>Cancel</button>
				<button type="submit" disabled={!ws.editor || ws.busy || !tab.dirty}>Save</button>
			</div>
		</form>
	</Modal>
{/if}
<Dialogs {ws} />

<style>
	.compact {
		width: auto;
		background: #21483f;
		color: white;
		border: 0;
		padding: 4px 8px;
		font-size: 12px;
	}
</style>
