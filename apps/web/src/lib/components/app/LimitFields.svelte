<script lang="ts">
	import type { Schemas } from '#lib/panel.svelte.ts';

	let { limits = $bindable() }: { limits: Schemas['Limits'] } = $props();
</script>

<label>
	CPU (millicores) <input required type="number" min="100" max="8000" bind:value={limits.cpu_millis} />
</label>
<label>
	Memory (MiB) <input required type="number" min="64" max="16384" bind:value={limits.memory_mib} />
</label>
<label>Processes <input required type="number" min="32" max="4096" bind:value={limits.pids} /></label>
