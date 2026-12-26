<script lang="ts">
	let { steps, current }: { steps: string[]; current: number } = $props();
</script>

<ol class="flex gap-2 text-white text-xs">
	{#each steps as step, i}
		<li
			class="flex-1 border-t-2 pt-2"
			class:text-lime-active={i <= current}
			aria-current={i === current ? 'step' : undefined}
		>
			{i + 1}. {step}
		</li>
	{/each}
</ol>
