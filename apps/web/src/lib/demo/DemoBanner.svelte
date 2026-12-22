<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
	const signedOutPage = $derived(page.route.id === '/login' || page.route.id === '/setup');
</script>

<div
	role="note"
	class="relative z-10 flex flex-wrap items-center justify-center gap-x-4 gap-y-1 bg-lime-active px-4 py-2 text-xs text-forest"
	class:lg:ml-[230px]={!signedOutPage && page.route.id !== '/apps/[slug]/editor'}
>
	<span>
		<strong>Keelhost demo.</strong> Sample data, nothing leaves your browser. Any code or password works.
	</span>
	<span class="flex gap-3">
		{#if signedOutPage}
			<a class="text-forest underline" href={resolve('/dashboard')}>Dashboard</a>
		{/if}
		<a class="text-forest underline" href={resolve('/login')}>Sign-in page</a>
		<a class="text-forest underline" href={resolve('/setup')}>Setup page</a>
	</span>
</div>
