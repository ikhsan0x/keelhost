<script lang="ts">
	import { page } from '$app/state';
	import CircleCheck from '@lucide/svelte/icons/circle-check';
	import CircleAlert from '@lucide/svelte/icons/circle-alert';
	import Info from '@lucide/svelte/icons/info';
	import X from '@lucide/svelte/icons/x';
	import { toasts } from '#lib/toast.svelte.ts';

	const ICONS = { success: CircleCheck, error: CircleAlert, info: Info };
	let region = $state<HTMLDivElement>();

	// A popover sits in the top layer, above an open <dialog>, as long as it was
	// shown last; so it is shown again when a toast arrives or a modal opens.
	let count = 0;
	let modals = 0;
	$effect(() => {
		const covered = toasts.modalsOpened > modals;
		const added = toasts.items.length > count;
		modals = toasts.modalsOpened;
		count = toasts.items.length;
		if (!region) return;
		const raise = covered || (added && document.querySelector('dialog:modal'));
		if (region.matches(':popover-open') && (!count || raise)) region.hidePopover();
		if (count && !region.matches(':popover-open')) region.showPopover();
	});
</script>

<div
	bind:this={region}
	popover="manual"
	class="toaster"
	class:editor={page.route.id === '/apps/[slug]/editor'}
	role="region"
	aria-label="Notifications"
>
	{#each toasts.items as toast (toast.id)}
		{@const Icon = ICONS[toast.kind]}
		<div
			class="toast {toast.kind}"
			role={toast.kind === 'error' ? 'alert' : 'status'}
			onpointerenter={() => toasts.hold(toast.id)}
			onpointerleave={() => toasts.release(toast)}
			onfocusin={() => toasts.hold(toast.id)}
			onfocusout={() => toasts.release(toast)}
		>
			<Icon size={18} />
			<p>{toast.text}</p>
			<button type="button" class="plain" aria-label="Dismiss" onclick={() => toasts.dismiss(toast.id)}>
				<X size={16} />
			</button>
		</div>
	{/each}
</div>

<style>
	.toaster.editor {
		top: auto;
		bottom: 3.5rem;
	}
</style>
