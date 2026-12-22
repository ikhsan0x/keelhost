<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import { MergeView, unifiedMergeView, Chunk } from '@codemirror/merge';
	import { EditorView } from '@codemirror/view';
	import { EditorState, Text } from '@codemirror/state';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import type { Workspace } from './workspace.svelte.ts';
	let { ws }: { ws: Workspace } = $props();
	const source = $derived(ws.comparison!);
	const old = $derived(Text.of(source.text.split('\n')));
	const local = $derived(Text.of(ws.active.text.split('\n')));
	const chunks = $derived(Chunk.build(old, local));
	let selected = $state(0);
	let host: HTMLDivElement;
	let width = $state(0);
	const side = $derived(width >= 660);
	const count = (text: Text, from: number, to: number) =>
		from === to ? 0 : text.lineAt(Math.min(to - 1, text.length)).number - text.lineAt(from).number + 1;
	$effect(() => {
		const root = host.shadowRoot ?? host.attachShadow({ mode: 'open' });
		const extensions = [
			EditorState.readOnly.of(true),
			EditorView.editable.of(false),
			EditorView.lineWrapping,
			EditorView.theme({ '&': { fontSize: '13px' }, '.cm-content': { padding: '12px 0' } })
		];
		const view = side
			? new MergeView({ parent: root, root, a: { doc: old, extensions }, b: { doc: local, extensions } })
			: new EditorView({
					parent: root,
					root,
					doc: local,
					extensions: [...extensions, unifiedMergeView({ original: old, mergeControls: false })]
				});
		const chunk = chunks[selected];
		if (chunk) {
			const editor = view instanceof MergeView ? view.b : view;
			editor.dispatch({ effects: EditorView.scrollIntoView(chunk.fromB, { y: 'start' }) });
		}
		return () => view.destroy();
	});
	async function revert(all: boolean) {
		const c = chunks[selected];
		if (
			!(await confirmAction({
				title: all ? 'Revert all changes?' : 'Revert this change?',
				body: 'Only the editor will change. Save manually to write to the server.',
				action: 'Revert',
				danger: true
			}))
		)
			return;
		if (all) {
			ws.active.crlf = source.crlf;
			ws.replace(ws.active, source.text);
		} else if (c) {
			let insert = old.sliceString(c.fromA, Math.max(c.fromA, c.toA - 1));
			if (c.fromA !== c.toA && c.toB <= local.length) insert += '\n';
			ws.replace(
				ws.active,
				local.sliceString(0, c.fromB) + insert + local.sliceString(Math.min(c.toB, local.length))
			);
		}
		ws.comparison = undefined;
	}
</script>

<Modal title="Compare changes" wide onclose={() => (ws.comparison = undefined)}>
	<div class="stack min-w-0 grid-cols-1">
		<div class="row">
			<span class="text-red-700">
				{source.server ? 'Latest server version' : 'Last saved'} · −{chunks.reduce(
					(n, c) => n + count(old, c.fromA, c.toA),
					0
				)}
			</span>
			<span class="text-brand">Local · +{chunks.reduce((n, c) => n + count(local, c.fromB, c.toB), 0)}</span>
		</div>
		{#if source.crlf !== ws.active.crlf}<p>Line endings differ.</p>{/if}
		{#if !chunks.length}<p>Text is identical.</p>{/if}
		<div
			bind:this={host}
			bind:clientWidth={width}
			class="max-h-[52dvh] overflow-auto border border-line rounded-lg"
		></div>
		<div class="row">
			{#if chunks.length}<label>
					Change<select bind:value={selected}>
						{#each chunks as c, i}<option value={i}>
								#{i + 1} · Line {local.lineAt(c.fromB).number}
							</option>{/each}
					</select>
				</label>
				<button onclick={() => revert(false)}>Revert change</button>{/if}
			<button class="danger" onclick={() => revert(true)}>Revert all</button>
			<button class="primary" onclick={() => (ws.comparison = undefined)}>Done</button>
		</div>
	</div>
</Modal>
