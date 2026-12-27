<script lang="ts">
	import CopyField from '#lib/components/CopyField.svelte';
	import Modal from '#lib/components/Modal.svelte';
	import type { Schemas } from '#lib/panel.svelte.ts';
	import { GIT_HOSTS, gitHost } from '#lib/webhook.ts';
	import { untrack } from 'svelte';

	// The only time the panel shows the secret of a webhook.
	let {
		made,
		repository,
		onclose
	}: { made: Schemas['PushWebhookCreated']; repository: string; onclose: () => void } = $props();
	let host = $state(untrack(() => gitHost(repository)));
	const steps = $derived(GIT_HOSTS.find((h) => h.name === host)?.steps ?? []);
</script>

<Modal title="Add the webhook at your Git host" {onclose}>
	<div class="stack">
		<CopyField label="Webhook address" value={made.url} />
		<CopyField label="Secret" value={made.secret} />
		<p>This is the only time the secret is shown.</p>
		<label>
			Your Git host
			<select bind:value={host}>
				{#each GIT_HOSTS as h (h.name)}<option>{h.name}</option>{/each}
			</select>
		</label>
		<ol class="list-decimal pl-5 grid gap-2">
			{#each steps as step (step)}<li>{step}</li>{/each}
		</ol>
		<div class="modal-actions">
			<button type="button" class="primary" onclick={onclose}>I added it</button>
		</div>
	</div>
</Modal>
