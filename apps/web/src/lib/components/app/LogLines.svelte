<script lang="ts">
	import type { Schemas } from '#lib/panel.svelte.ts';

	let {
		lines,
		label,
		empty,
		box = $bindable()
	}: {
		lines: Schemas['LogLineView'][];
		label: string;
		empty: string;
		box?: HTMLElement;
	} = $props();

	/** Local time of day; the full time is in the tooltip. */
	function clock(at: string): string {
		const time = new Date(at);
		return Number.isNaN(time.getTime()) ? '' : time.toLocaleTimeString([], { hour12: false });
	}
</script>

<!-- A scrolling region must be reachable by keyboard. -->
<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div
	bind:this={box}
	class="relative overflow-auto max-h-[32rem] rounded-xl bg-black/20 p-4 font-mono text-xs leading-5"
	role="region"
	aria-label={label}
	tabindex="0"
>
	{#each lines as line}
		<div class="flex gap-3" class:text-red-300={line.stderr}>
			<time class="shrink-0 opacity-60" datetime={line.at || undefined} title={line.at}>
				{clock(line.at)}
			</time>
			<span class="whitespace-pre-wrap break-all">
				{#if line.stderr}<span class="sr-only">error output: </span>{/if}{line.text}
			</span>
		</div>
	{:else}<p>{empty}</p>{/each}
</div>
