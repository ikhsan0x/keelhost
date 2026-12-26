<script lang="ts">
	import LimitFields from '#lib/components/app/LimitFields.svelte';
	import { api, guarded, message, type Schemas } from '#lib/panel.svelte.ts';
	import { splitDomains } from '#lib/source.ts';

	let { oncreated, oncancel }: { oncreated: (slug: string, done: string) => void; oncancel: () => void } = $props();
	const form = $state({
		slug: '', domains: '', title: '', user: '', email: '', password: '',
		volume: 4096, database: 1024, databaseMemory: 256
	});
	let limits = $state({ cpu_millis: 1000, memory_mib: 512, pids: 256 });
	let busy = $state(false);
	let error = $state('');

	async function create(e: SubmitEvent) {
		e.preventDefault();
		const body: Schemas['CreateWordpress'] = {
			slug: form.slug,
			domains: splitDomains(form.domains),
			title: form.title,
			admin_user: form.user,
			admin_email: form.email,
			admin_password: form.password,
			limits,
			volume_mib: form.volume,
			database_mib: form.database,
			database_memory_mib: form.databaseMemory
		};
		busy = true;
		const { data, error: err } = await guarded(() => api.POST('/api/templates/wordpress', { body }));
		busy = false;
		if (!data) return (error = message(err));
		form.password = '';
		oncreated(data.slug, `${data.slug} is being set up. The first deploy takes a few minutes.`);
	}
</script>

<form class="stack" onsubmit={create}>
	<p class="muted">
		WordPress with its own MariaDB database and a volume for its files. Keelhost sets it up and deploys it; you log
		in at <code>/wp-admin</code>.
	</p>
	<label>Name (lowercase, digits, dashes) <input bind:value={form.slug} required /></label>
	<label>
		Domains (comma separated) <input bind:value={form.domains} placeholder="blog.example.com" required />
	</label>
	<p class="muted">The first one becomes the address of the site.</p>
	<label>Site title <input bind:value={form.title} maxlength="200" required /></label>
	<fieldset>
		<legend>WordPress administrator</legend>
		<label>
			User name <input
				bind:value={form.user}
				minlength="3"
				maxlength="60"
				autocomplete="off"
				spellcheck="false"
				required
			/>
		</label>
		<label>Email address <input type="email" bind:value={form.email} required /></label>
		<label>
			Password <input
				type="password"
				bind:value={form.password}
				minlength="12"
				maxlength="128"
				autocomplete="new-password"
				required
			/>
		</label>
		<p class="muted">At least 12 characters. The panel forgets it once the site is live.</p>
	</fieldset>
	<details>
		<summary class="cursor-pointer">Sizes and limits</summary>
		<div class="stack mt-3">
			<label>
				Volume for the site in MiB <input
					type="number"
					bind:value={form.volume}
					min="512"
					max="1048576"
					required
				/>
			</label>
			<label>
				Volume for the database in MiB <input
					type="number"
					bind:value={form.database}
					min="512"
					max="1048576"
					required
				/>
			</label>
			<label>
				Database memory (MiB) <input
					type="number"
					bind:value={form.databaseMemory}
					min="128"
					max="16384"
					required
				/>
			</label>
			<LimitFields bind:limits />
		</div>
	</details>
	<p class="muted">
		This reserves {((form.volume + form.database) / 1024).toFixed(1)} GiB of disk right away. The sizes cannot be changed
		later from the panel.
	</p>
	{#if error}<p class="error" role="alert">{error}</p>{/if}
	<div class="modal-actions">
		<button type="button" onclick={oncancel}>Cancel</button>
		<button type="submit" disabled={busy}>{busy ? 'Creating…' : 'Create and deploy'}</button>
	</div>
</form>
