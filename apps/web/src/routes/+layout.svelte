<script lang="ts">
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import StepUpDialog from '#lib/components/StepUpDialog.svelte';
	import { api, session } from '#lib/panel.svelte.ts';
	import '../app.css';

	let { children } = $props();
	const open = ['/setup', '/login'];

	$effect(() => {
		void (async () => {
			if (!session.loaded) await session.refresh();
			const path = page.url.pathname;
			if (session.me || open.includes(path)) return;
			const { data } = await api.GET('/api/setup');
			await goto(data?.needed ? '/setup' : '/login');
		})();
	});

	async function logout() {
		await api.POST('/api/auth/logout');
		session.me = null;
		await goto('/login');
	}
</script>

{#if session.me}
	<nav>
		<a href="/dashboard">Dashboard</a>
		<a href="/">Apps</a>
		<a href="/alerts">Alerts</a>
		<a href="/audit">Audit log</a>
		<a href="/backups">Backups</a>
		<a href="/settings">Settings</a>
		<span class="spacer"></span>
		<span>{session.me.username}</span>
		<button onclick={logout}>Sign out</button>
	</nav>
{/if}

<main>
	{#if session.loaded}
		{@render children()}
	{/if}
</main>

<StepUpDialog />
