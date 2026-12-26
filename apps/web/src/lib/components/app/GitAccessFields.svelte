<script lang="ts">
	import type { TokenForm } from '#lib/source.ts';

	let { form = $bindable() }: { form: TokenForm } = $props();
</script>

<label>
	Access token <input type="password" bind:value={form.token} autocomplete="off" spellcheck="false" required />
</label>
<label>
	User name for the token (optional) <input
		bind:value={form.username}
		autocomplete="off"
		spellcheck="false"
	/>
</label>
<p class="muted">
	Make a token that can only read this one repository. On GitHub: Settings, Developer settings, Fine-grained
	tokens, this repository only, Contents: Read-only. The user name is needed for GitLab deploy tokens.
</p>
