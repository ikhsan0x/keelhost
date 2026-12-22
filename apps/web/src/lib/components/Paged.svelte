<script lang="ts" generics="T">
	import type { Snippet } from 'svelte';
	import { tick } from 'svelte';

	let {
		items,
		label,
		children,
		more,
		reset = ''
	}: {
		items: T[];
		label: string;
		children: Snippet<[T[]]>;
		more?: () => Promise<void>;
		reset?: string;
	} = $props();

	const size = 10;
	const pages = $derived(Math.max(1, Math.ceil(items.length / size)));
	let current = $state(1);
	let loading = $state(false);
	let start = $state<HTMLDivElement>();
	const offset = $derived((current - 1) * size);
	const first = $derived(Math.max(1, Math.min(current - 1, pages - 2)));

	$effect(() => {
		void reset;
		current = 1;
	});
	$effect(() => {
		if (current > pages) current = pages;
	});

	async function change(target: number) {
		const previous = reset;
		if (target > pages && more) {
			loading = true;
			try {
				await more();
			} finally {
				loading = false;
			}
		}
		if (previous !== reset || target > pages) return;
		current = target;
		await tick();
		if (start && start.getBoundingClientRect().top < 0) start.scrollIntoView();
	}
</script>

<div bind:this={start} class="min-w-0 scroll-mt-4">
	{@render children(items.slice(offset, offset + size))}
	{#if pages > 1 || more}
		<nav aria-label={label + ' pages'} class="row px-3 py-3 border-t border-line">
			<span class="text-xs text-muted" aria-live="polite">
				{offset + 1}–{Math.min(offset + size, items.length)} of {items.length}{more ? '+' : ''}
			</span>
			<div class="flex flex-wrap items-center gap-1">
				<button class="px-2" disabled={loading || current === 1} onclick={() => change(current - 1)}>
					Previous
				</button>
				{#each Array(Math.min(3, pages)) as _, i}
					{@const n = first + i}
					<button
						class="px-2 min-w-8"
						class:primary={current === n}
						aria-current={current === n ? 'page' : undefined}
						disabled={loading}
						onclick={() => change(n)}
					>
						{n}
					</button>
				{/each}
				<button
					class="px-2"
					disabled={loading || (current === pages && !more)}
					onclick={() => change(current + 1)}
				>
					{loading ? 'Loading…' : 'Next'}
				</button>
			</div>
		</nav>
	{/if}
</div>
