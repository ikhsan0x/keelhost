<script lang="ts">
	import QrCode from '#lib/components/account/QrCode.svelte';
	import type { Schemas } from '#lib/panel.svelte.ts';

	let { enrollment }: { enrollment: Schemas['TotpEnrollment'] } = $props();
	/** Groups of four are easier to type. */
	const secret = $derived(enrollment.secret.match(/.{1,4}/g)?.join(' '));
</script>

<div class="stack justify-items-center text-center">
	<QrCode text={enrollment.otpauth_uri} label="QR code with the authenticator secret" />
	<p class="muted">
		On this device? <a href={enrollment.otpauth_uri}>Open it in your authenticator app</a>.
	</p>
	<p class="muted">Or type this secret: <code class="text-ink" data-secret={enrollment.secret}>{secret}</code></p>
</div>
