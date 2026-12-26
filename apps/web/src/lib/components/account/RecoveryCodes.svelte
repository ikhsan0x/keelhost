<script lang="ts">
	import { toasts } from '#lib/toast.svelte.ts';
	import Copy from '@lucide/svelte/icons/copy';
	import Download from '@lucide/svelte/icons/download';

	let { codes }: { codes: string[] } = $props();
	const text = $derived(codes.join('\n'));

	async function copy() {
		try {
			await navigator.clipboard.writeText(text);
			toasts.success('Recovery codes copied.');
		} catch {
			toasts.error('Copying was refused. Select the codes and copy them yourself.');
		}
	}

	function download() {
		const url = URL.createObjectURL(new Blob([`${text}\n`], { type: 'text/plain' }));
		const link = document.createElement('a');
		link.href = url;
		link.download = 'keelhost-recovery-codes.txt';
		link.click();
		URL.revokeObjectURL(url);
	}
</script>

<p>Each code signs you in once if you lose your authenticator. They are shown only now.</p>
<pre>{text}</pre>
<div class="flex flex-wrap gap-2">
	<button type="button" onclick={copy}><Copy size={16} />Copy</button>
	<button type="button" onclick={download}><Download size={16} />Download</button>
</div>
