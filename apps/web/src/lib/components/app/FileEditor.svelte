<script lang="ts">
	import { beforeNavigate } from '$app/navigation';
	import { onMount, untrack } from 'svelte';
	import Undo from '@lucide/svelte/icons/undo-2';
	import Redo from '@lucide/svelte/icons/redo-2';
	import Search from '@lucide/svelte/icons/search';
	import Sun from '@lucide/svelte/icons/sun';
	import Moon from '@lucide/svelte/icons/moon';
	import { toasts } from '#lib/toast.svelte.ts';
	import Modal from '#lib/components/Modal.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { join } from '#lib/files.ts';
	import { api, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';

	// Edits `file`, or makes a new one in `folder`.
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

	// The editor is mounted anew for each file. The editor uses \n, so
	// Windows line ends are taken out here and put back when saving.
	// svelte-ignore state_referenced_locally
	const windows = !!file?.text.includes('\r\n');
	// svelte-ignore state_referenced_locally
	let original = $state((file?.text ?? '').replaceAll('\r\n', '\n'));
	let version = $state(untrack(() => file?.version ?? null));
	let text = $state(untrack(() => original));
	let name = $state('');
	let busy = $state(false);
	const dirty = $derived(text !== original);

	async function save(e: SubmitEvent) {
		e.preventDefault();
		if (busy || !editor || (file && !dirty)) return;
		busy = true;
		const target = file?.name ?? name;
		const body = {
			path: join(folder, target),
			text: windows ? text.replaceAll('\n', '\r\n') : text,
			version
		};
		const saved = await perform(
			() => api.PUT('/api/apps/{slug}/files/text', { params: { path: { slug } }, body }),
			`${target} saved.`
		);
		busy = false;
		if (!saved) return;
		if (full && saved.data) {
			original = text;
			version = saved.data.version;
			return;
		}
		onsaved?.();
		onclose();
	}

	async function mayClose() {
		if (busy) return false;
		if (!dirty) return true;
		return confirmAction({
			title: 'Discard your changes?',
			body: 'The text you typed has not been saved.',
			action: 'Discard changes',
			danger: true
		});
	}

	async function cancel() {
		if (busy || !(await mayClose())) return;
		original = text;
		onclose();
	}
	beforeNavigate(({ cancel, willUnload }) => {
		if (!dirty) return;
		if (willUnload || !window.confirm('Discard your unsaved changes?')) cancel();
	});

	type EditorModule = typeof import('#lib/code-editor.ts');
	let host: HTMLDivElement;
	let editor = $state.raw<ReturnType<EditorModule['mountEditor']>>();
	let library = $state.raw<EditorModule>();
	let failed = $state(false);
	let wrap = $state(false),
		dark = $state(true);
	let line = $state(1),
		column = $state(1);
	const language = $derived(library?.languageFor(file?.name ?? name) ?? 'text');
	onMount(() => {
		let disposed = false;
		void import('#lib/code-editor.ts')
			.then((mod) => {
				if (disposed) return;
				library = mod;
				editor = mod.mountEditor(
					host,
					text,
					(t) => (text = t),
					(ln, col) => {
						line = ln;
						column = col;
					}
				);
			})
			.catch(() => {
				if (!disposed) failed = true;
			});
		return () => {
			disposed = true;
			editor?.destroy();
		};
	});
	$effect(() => {
		const view = editor;
		if (!view) return;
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
		editor?.configure(wrap, busy, dark);
	});
	function shortcut(e: KeyboardEvent) {
		if (!(e.ctrlKey || e.metaKey) || e.key.toLowerCase() !== 's') return;
		e.preventDefault();
		// Do not submit through a confirmation or step-up dialog.
		const activeDialog = document.activeElement?.closest('dialog');
		if (activeDialog && !activeDialog.contains(host)) return;
		if (editor && !busy && (dirty || !file)) host.closest('form')?.requestSubmit();
	}
</script>

<svelte:window onkeydown={shortcut} />
{#snippet field()}
	<div class="row gap-2 px-3 py-2 bg-canvas border-y border-line">
		<div class="flex items-center gap-2">
			<button
				type="button"
				class="plain"
				aria-label="Undo"
				title="Undo"
				disabled={busy}
				onclick={() => editor?.undo()}
			>
				<Undo size={17} />
			</button>
			<button
				type="button"
				class="plain"
				aria-label="Redo"
				title="Redo"
				disabled={busy}
				onclick={() => editor?.redo()}
			>
				<Redo size={17} />
			</button>
			<button type="button" class="plain" onclick={() => editor?.find()}>
				<Search size={16} />Find & replace
			</button>
		</div>
		<div class="flex items-center gap-3">
			<span class="text-muted uppercase text-xs">{language}</span>
			<label><input type="checkbox" bind:checked={wrap} />Word wrap</label>
			<button
				type="button"
				class="plain"
				aria-label="Toggle dark theme"
				aria-pressed={dark}
				onclick={() => (dark = !dark)}
			>
				{#if dark}<Sun size={17} />{:else}<Moon size={17} />{/if}
			</button>
		</div>
	</div>
	{#if failed}<p role="alert" class="error">Cannot load editor. Reload the page to try again.</p>
	{:else if !editor}<p role="status">Loading editor…</p>{/if}
	<div class={['min-w-0 overflow-hidden', full ? 'flex-1 min-h-0' : 'h-[50dvh]']} bind:this={host}></div>
{/snippet}
{#if full}
	<form onsubmit={save} class="flex flex-col flex-1 min-h-0 bg-white">
		<header class="row p-4">
			<div class="min-w-0">
				<p class="muted">{slug} / File editor</p>
				<h1 class="text-base font-mono break-all">{join(folder, file?.name ?? '')}</h1>
			</div>
			<div class="flex flex-wrap gap-2 items-center">
				<button type="button" disabled={busy} onclick={cancel}> Back to files </button><button
					type="submit"
					disabled={!dirty || busy}
				>
					{busy ? 'Saving…' : 'Save changes'}
				</button>
			</div>
		</header>
		{@render field()}
		<footer class="row px-4 py-3 text-xs text-muted">
			<span role="status">{dirty ? 'Unsaved changes' : 'No unsaved changes'}</span>
			<span>
				Ln {line}, Col {column} · {windows ? 'CRLF' : 'LF'} · UTF-8
			</span>
			<span class="max-sm:hidden">Ctrl / ⌘ + S to save</span>
		</footer>
	</form>
{:else}
	<Modal title={file ? file.name : 'New text file'} wide {mayClose} {onclose}>
		<form class="stack min-w-0 grid-cols-1" onsubmit={save}>
			{#if !file}
				<label>
					Name
					<input
						bind:value={name}
						placeholder="config.yml"
						autocomplete="off"
						autocapitalize="off"
						spellcheck="false"
						required
					/>
				</label>
			{/if}
			<div class="min-w-0 overflow-hidden border border-line rounded-xl">{@render field()}</div>
			<div class="modal-actions">
				<button type="button" onclick={cancel}>Cancel</button>
				<button type="submit" disabled={!editor || busy || (!!file && !dirty)}>Save</button>
			</div>
		</form>
	</Modal>
{/if}
