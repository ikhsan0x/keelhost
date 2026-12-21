<script lang="ts">
	import { resolve } from '$app/paths';
	import { page } from '$app/state';
</script>

<svelte:head><title>{page.status} · Keelhost</title></svelte:head>

<section class="card">
	<h1>{page.status === 404 ? 'Page not found' : 'Something went wrong'}</h1>
	<p class="muted">{page.status === 404 ? 'There is nothing at this address.' : page.error?.message}</p>
	<a class="button justify-self-start" href={resolve('/dashboard')}>Go to the dashboard</a>
</section>
