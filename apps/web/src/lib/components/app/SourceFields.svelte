<script lang="ts">
	import type { SourceForm } from '#lib/source.ts';
	import { untrack } from 'svelte';

	let { form = $bindable() }: { form: SourceForm } = $props();
	/** Open from the start if something in it is set. */
	const customized = untrack(() => !!(form.folder || form.build || form.start || form.ownPort));
</script>

{#snippet command(label: string, value: string, placeholder: string, set: (text: string) => void)}
	<label>
		{label}, one argument per line
		<textarea
			bind:value={() => value, set}
			rows="3"
			class="font-mono"
			{placeholder}
			autocapitalize="off"
			spellcheck="false"
		></textarea>
	</label>
{/snippet}

<fieldset>
	<legend>Source</legend>
	<label><input type="radio" bind:group={form.kind} value="git_auto" /> Git repository</label>
	<label>
		<input type="radio" bind:group={form.kind} value="git_dockerfile" /> Git repository with a Dockerfile elsewhere
	</label>
	<label><input type="radio" bind:group={form.kind} value="static_site" /> Static site from Git</label>
	<label><input type="radio" bind:group={form.kind} value="oci_image" /> Container image</label>
</fieldset>
{#if form.kind === 'oci_image'}
	<label>Container image <input bind:value={form.image} placeholder="ghcr.io/acme/web:1.0" required /></label>
{:else}
	<label>
		Git URL (https) <input
			bind:value={form.url}
			placeholder="https://github.com/acme/web.git"
			required
		/>
	</label>
	<label>Branch <input bind:value={form.branch} required /></label>
{/if}
{#if form.kind === 'git_auto'}
	<p class="muted">
		Keelhost builds it with its Dockerfile. Without one, it finds out how to build and start an app for Node.js,
		Bun, Python or Go, or serves the pages. The build log says what it found.
	</p>
	<details open={customized}>
		<summary class="cursor-pointer">Build settings</summary>
		<div class="stack mt-3">
			<label>
				Folder of the app <input
					bind:value={form.folder}
					placeholder="apps/web"
					autocapitalize="off"
					spellcheck="false"
				/>
			</label>
			{@render command('Build command', form.build, 'bun\nrun\nbuild', (text) => (form.build = text))}
			{@render command('Start command', form.start, 'node\nserver.js', (text) => (form.start = text))}
			<label>
				Port the app listens on <input type="number" bind:value={form.ownPort} min="1" max="65535" />
			</label>
			<p class="muted">
				Leave empty what Keelhost should find out. The app gets its port in <code>PORT</code>; enter one only if the
				app ignores that. The commands are not run by a shell, and are not used with a Dockerfile.
			</p>
		</div>
	</details>
{:else if form.kind === 'git_dockerfile'}
	<label>Dockerfile path <input bind:value={form.dockerfile} required /></label>
{:else if form.kind === 'static_site'}
	<p class="muted">
		Every file in the branch is served as is, except dotfiles other than <code>.well-known</code>. Nothing is built.
	</p>
{/if}
{#if form.kind === 'git_dockerfile' || form.kind === 'oci_image'}
	<label>
		Port the app listens on <input type="number" bind:value={form.port} min="1" max="65535" required />
	</label>
{/if}
