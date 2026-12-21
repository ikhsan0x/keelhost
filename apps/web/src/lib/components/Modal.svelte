<script lang="ts">
	import type { Snippet } from 'svelte';
	import { untrack } from 'svelte';
	import { toasts } from '#lib/toast.svelte.ts';
	import X from '@lucide/svelte/icons/x';

	// Open while mounted: render it inside an {#if} and unmount it in `onclose`.
	let {
		title,
		onclose,
		backdropCloses = false,
		children
	}: { title: string; onclose: () => void; backdropCloses?: boolean; children: Snippet } = $props();

	const uid = $props.id();
	let dialog = $state<HTMLDialogElement>();
	$effect(() => {
		dialog?.showModal();
		untrack(() => toasts.modalsOpened++);
	});

	function onpointerdown(e: PointerEvent) {
		// The dialog has no padding of its own, so only the backdrop hits it directly.
		if (backdropCloses && e.target === dialog) {
			e.preventDefault();
			onclose();
		}
	}
</script>

<dialog bind:this={dialog} class="modal" aria-labelledby={uid} {onclose} {onpointerdown}>
	<div class="p-5 sm:p-6">
		<div class="flex items-start justify-between gap-3 mb-4">
			<h2 id={uid} class="text-lg">{title}</h2>
			<button type="button" class="plain -mr-1" aria-label="Close" onclick={onclose}><X size={18} /></button>
		</div>
		{@render children()}
	</div>
</dialog>
