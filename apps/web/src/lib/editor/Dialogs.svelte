<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import PathDialog from '#lib/components/app/PathDialog.svelte';
	import Preferences from './Preferences.svelte';
	import type { Workspace } from './workspace.svelte.ts';
	let { ws }: { ws: Workspace } = $props();
</script>

{#if ws.prompt}
	{@const prompt = ws.prompt}
	{@const create = prompt.kind.startsWith('New')}
	<PathDialog
		title={prompt.kind}
		action={create ? 'Create' : prompt.kind}
		label="Path relative to volume"
		initial={prompt.path + (create && prompt.path ? '/' : '')}
		onsave={(path) => ws.submit(path)}
		onclose={() => (ws.prompt = undefined)}
	/>
{/if}
{#if ws.settings}<Preferences {ws} />{/if}
{#if ws.help}
	<Modal title="Keyboard shortcuts" onclose={() => (ws.help = false)}>
		<div class="stack">
			{#each [['Save', 'S'], ['Save as', 'Shift + S'], ['Save all', 'Alt + S'], ['Find & replace', 'F'], ['Go to line', 'Alt + G'], ['Toggle comment', '/'], ['Undo', 'Z']] as row}
				<div class="row">{row[0]}<kbd>Ctrl / ⌘ + {row[1]}</kbd></div>
			{/each}
			<div class="row">Rename<kbd>F2</kbd></div>
		</div>
	</Modal>
{/if}
{#if ws.report.length && !ws.conflict && !ws.comparison && !ws.prompt}
	<Modal title="Save all results" onclose={() => (ws.report = [])}>
		{#each ws.report as result}<p class="py-2 border-b border-line">{result}</p>{/each}
	</Modal>
{/if}
{#if ws.conflict}
	<Modal title="File changed on server" onclose={() => (ws.conflict = false)}>
		<p class="mb-4">
			Your edits to {ws.active.path} are still here. Compare with the server or save a separate copy.
		</p>
		<div class="row">
			<button onclick={() => (ws.conflict = false)}>Cancel</button>
			<button
				onclick={() => {
					ws.conflict = false;
					void ws.reload();
				}}
			>
				Reload
			</button>
			<button
				onclick={() => {
					ws.conflict = false;
					ws.prompt = { kind: 'Save as', path: ws.active.path };
				}}
			>
				Save as
			</button>
			<button
				class="primary"
				onclick={() => {
					ws.conflict = false;
					void ws.compare(true);
				}}
			>
				Compare changes
			</button>
		</div>
	</Modal>
{/if}
{#if ws.comparison}
	{#await import('./Compare.svelte')}
		<p role="status">Loading comparison…</p>
	{:then module}
		<module.default {ws} />
	{:catch}
		<Modal title="Comparison unavailable" onclose={() => (ws.comparison = undefined)}>
			Your edits are unchanged.
		</Modal>
	{/await}
{/if}
