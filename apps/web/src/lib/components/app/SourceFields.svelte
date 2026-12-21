<script lang="ts">
	import type { SourceForm } from '#lib/source.ts';

	let { form = $bindable() }: { form: SourceForm } = $props();
</script>

<fieldset>
	<legend>Source</legend>
	<label><input type="radio" bind:group={form.kind} value="oci_image" /> Container image</label>
	<label>
		<input type="radio" bind:group={form.kind} value="git_dockerfile" /> Git repository with a Dockerfile
	</label>
	<label><input type="radio" bind:group={form.kind} value="static_site" /> Static site from Git</label>
</fieldset>
{#if form.kind === 'oci_image'}
	<label>Container image <input bind:value={form.image} placeholder="ghcr.io/acme/web:1.0" required /></label>
{:else}
	<label>
		Public Git URL (https) <input
			bind:value={form.url}
			placeholder="https://github.com/acme/web.git"
			required
		/>
	</label>
	<label>Branch <input bind:value={form.branch} required /></label>
	{#if form.kind === 'git_dockerfile'}
		<label>Dockerfile path <input bind:value={form.dockerfile} required /></label>
	{:else}
		<p class="muted">
			Every file in the branch is served as is, except dotfiles other than <code>.well-known</code>.
			Nothing is built.
		</p>
	{/if}
{/if}
{#if form.kind !== 'static_site'}
	<label>
		Port the app listens on <input type="number" bind:value={form.port} min="1" max="65535" required />
	</label>
{/if}
