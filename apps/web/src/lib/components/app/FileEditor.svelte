<script lang="ts">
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
		onsaved,
		onclose
	}: {
		slug: string;
		folder: string;
		file?: Schemas['TextFile'] & { name: string };
		onsaved: () => void;
		onclose: () => void;
	} = $props();

	// The editor is mounted anew for each file. A text field only knows \n, so
	// Windows line ends are taken out here and put back when saving.
	// svelte-ignore state_referenced_locally
	const windows = !!file?.text.includes('\r\n');
	// svelte-ignore state_referenced_locally
	const original = (file?.text ?? '').replaceAll('\r\n', '\n');
	let text = $state(original);
	let name = $state('');
	let busy = $state(false);
	const dirty = $derived(text !== original);

	async function save(e: SubmitEvent) {
		e.preventDefault();
		busy = true;
		const target = file?.name ?? name;
		const body = {
			path: join(folder, target),
			text: windows ? text.replaceAll('\n', '\r\n') : text,
			version: file?.version ?? null
		};
		const saved = await perform(
			() => api.PUT('/api/apps/{slug}/files/text', { params: { path: { slug } }, body }),
			`${target} saved.`
		);
		busy = false;
		if (!saved) return;
		onsaved();
		onclose();
	}

	async function mayClose() {
		if (!dirty) return true;
		return confirmAction({
			title: 'Discard your changes?',
			body: 'The text you typed has not been saved.',
			action: 'Discard changes',
			danger: true
		});
	}

	async function cancel() {
		if (await mayClose()) onclose();
	}
</script>

<Modal title={file ? file.name : 'New text file'} wide {mayClose} {onclose}>
	<form class="stack" onsubmit={save}>
		{#if !file}
			<label>
				Name
				<input bind:value={name} placeholder="config.yml" autocomplete="off" autocapitalize="off" spellcheck="false" required />
			</label>
		{/if}
		<textarea
			class="font-mono text-[13px] h-[55dvh] resize-none whitespace-pre overflow-auto"
			aria-label="Text"
			bind:value={text}
			spellcheck="false"
			autocapitalize="off"
			autocomplete="off"
		></textarea>
		<div class="modal-actions">
			<button type="button" onclick={cancel}>Cancel</button>
			<button type="submit" disabled={busy || (!!file && !dirty)}>Save</button>
		</div>
	</form>
</Modal>
