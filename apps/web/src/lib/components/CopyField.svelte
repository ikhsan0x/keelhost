<script lang="ts">
	import { toasts } from '#lib/toast.svelte.ts';
	import Copy from '@lucide/svelte/icons/copy';

	let { label, value }: { label: string; value: string } = $props();

	async function copy() {
		try {
			await navigator.clipboard.writeText(value);
			toasts.success(`${label} copied.`);
		} catch {
			toasts.error('Copying was refused. Select the text and copy it yourself.');
		}
	}
</script>

<div class="grid gap-2">
	<div class="row">
		<strong>{label}</strong>
		<button type="button" aria-label={`Copy ${label.toLowerCase()}`} onclick={copy}><Copy size={16} />Copy</button>
	</div>
	<pre data-copy={label}>{value}</pre>
</div>
