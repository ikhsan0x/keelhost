<script lang="ts">
	import { beforeNavigate } from '$app/navigation';
	import { untrack } from 'svelte';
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

	// The editor is mounted anew for each file. A text field only knows \n, so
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
		if (busy) return;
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
	function shortcut(e: KeyboardEvent) {
		if (full && (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's') {
			e.preventDefault();
			if (!busy && dirty && !document.querySelector('dialog:modal')) editor?.form?.requestSubmit();
		}
	}
	let editor = $state<HTMLTextAreaElement>();
	let position = $state(0);
	let wrap = $state(false);
	const lines = $derived(text.slice(0, position).split('\n'));
	function cursor() {
		position = editor?.selectionStart ?? 0;
	}
</script>

<svelte:window onkeydown={shortcut} />
{#snippet field()}
	<textarea
		bind:this={editor}
		aria-label="Text"
		bind:value={text}
		readonly={busy}
		spellcheck="false"
		autocapitalize="off"
		autocomplete="off"
		onkeyup={cursor}
		onclick={cursor}
		oninput={cursor}
		class={[
			'font-mono text-[13px] resize-none overflow-auto',
			wrap ? 'whitespace-pre-wrap' : 'whitespace-pre',
			full
				? 'min-h-0 flex-1 leading-6 bg-forest text-emerald-50 p-4 sm:p-6 rounded-none border-0'
				: 'h-[55dvh]'
		]}></textarea>
{/snippet}
{#if full}
	<form onsubmit={save} class="flex flex-col flex-1 min-h-0 bg-white">
		<header class="row p-4">
			<div class="min-w-0">
				<p class="muted">{slug} / File editor</p>
				<h1 class="text-base font-mono break-all">{join(folder, file?.name ?? '')}</h1>
			</div>
			<div class="flex flex-wrap gap-2 items-center">
				<label class="mr-2"><input type="checkbox" bind:checked={wrap} />Word wrap</label><button
					type="button"
					disabled={busy}
					onclick={cancel}
				>
					Back to files
				</button><button type="submit" disabled={!dirty || busy}>{busy ? 'Saving…' : 'Save changes'}</button>
			</div>
		</header>
		{@render field()}
		<footer class="row px-4 py-3 text-xs text-muted">
			<span role="status">{dirty ? 'Unsaved changes' : 'No unsaved changes'}</span>
			<span>
				Ln {lines.length}, Col {(lines.at(-1)?.length ?? 0) + 1} · {windows ? 'CRLF' : 'LF'} · UTF-8
			</span>
			<span class="max-sm:hidden">Ctrl / ⌘ + S to save</span>
		</footer>
	</form>
{:else}
	<Modal title={file ? file.name : 'New text file'} wide {mayClose} {onclose}>
		<form class="stack" onsubmit={save}>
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
			{@render field()}
			<div class="modal-actions">
				<button type="button" onclick={cancel}>Cancel</button>
				<button type="submit" disabled={busy || (!!file && !dirty)}>Save</button>
			</div>
		</form>
	</Modal>
{/if}
