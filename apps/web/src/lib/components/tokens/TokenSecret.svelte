<script lang="ts">
	import Modal from '#lib/components/Modal.svelte';
	import type { Schemas } from '#lib/panel.svelte.ts';
	import { toasts } from '#lib/toast.svelte.ts';
	import Copy from '@lucide/svelte/icons/copy';

	// The only time the panel shows a token.
	let { made, onclose }: { made: Schemas['TokenCreated']; onclose: () => void } = $props();
	const example = `curl -H "Authorization: Bearer $KEELHOST_TOKEN" \\\n  ${location.origin}/api/token`;

	async function copy() {
		try {
			await navigator.clipboard.writeText(made.token);
			toasts.success('Token copied.');
		} catch {
			toasts.error('Copying was refused. Select the token and copy it yourself.');
		}
	}
</script>

<Modal title={`Copy ${made.info.name}`} {onclose}>
	<div class="stack">
		<p>
			This is the only time the token is shown. Keep it where your script keeps its secrets, not in the script or in
			Git.
		</p>
		<pre data-token>{made.token}</pre>
		<div><button type="button" onclick={copy}><Copy size={16} />Copy token</button></div>
		<p class="muted">Try it from a terminal that reaches this panel, with the token in <code>KEELHOST_TOKEN</code>:</p>
		<pre>{example}</pre>
		<div class="modal-actions">
			<button type="button" class="primary" onclick={onclose}>I copied it</button>
		</div>
	</div>
</Modal>
