<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import { defaults } from './preferences.ts';
	import type { Workspace } from './workspace.svelte.ts';
	let { ws }: { ws: Workspace } = $props();
	const toggles = [
		['tabs', 'Indent with tabs'],
		['wrap', 'Word wrap'],
		['numbers', 'Line numbers'],
		['active', 'Highlight active line'],
		['spaces', 'Show whitespace'],
		['brackets', 'Match brackets'],
		['close', 'Auto-close brackets'],
		['complete', 'Autocomplete'],
		['folds', 'Code folding'],
		['format', 'Format on save']
	] as const;
</script>

<Modal title="Editor preferences" onclose={() => (ws.settings = false)}>
	<div class="stack">
		<label>
			Theme<select bind:value={ws.prefs.theme}>
				<option value="dark">Dark</option><option value="light">Light</option><option value="system">
					System
				</option>
			</select>
		</label>
		<label>
			Font size · {ws.prefs.font}px<input type="range" min="12" max="24" bind:value={ws.prefs.font} />
		</label>
		<label>
			Tab size<select bind:value={ws.prefs.size}>
				{#each [2, 4, 8] as size}<option value={size}>{size}</option>{/each}
			</select>
		</label>
		<div class="grid sm:grid-cols-2 gap-2">
			{#each toggles as [key, label]}<label>
					<input type="checkbox" bind:checked={ws.prefs[key]} />{label}
				</label>{/each}
		</div>
		<div class="row">
			<button onclick={() => (ws.prefs = { ...defaults })}>Reset preferences</button><button
				class="primary"
				onclick={() => (ws.settings = false)}
			>
				Done
			</button>
		</div>
	</div>
</Modal>
