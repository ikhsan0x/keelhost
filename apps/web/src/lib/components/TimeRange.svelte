<script lang="ts">
	import { RANGES, type Range } from '#lib/format.ts';
	let { range = $bindable() }: { range: Range } = $props();
</script>

<div class="range" role="group" aria-label="Time range">
	{#each RANGES as r}
		<button class:active={range === r} aria-pressed={range === r} onclick={() => (range = r)}>{r}</button>
	{/each}
</div>
