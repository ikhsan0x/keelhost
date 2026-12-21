<script lang="ts">
	import { goto, afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import LayoutDashboard from '@lucide/svelte/icons/layout-dashboard';
	import Layers from '@lucide/svelte/icons/layers';
	import Bell from '@lucide/svelte/icons/bell';
	import History from '@lucide/svelte/icons/history';
	import Database from '@lucide/svelte/icons/database';
	import Settings from '@lucide/svelte/icons/settings';
	import Menu from '@lucide/svelte/icons/menu';
	import Server from '@lucide/svelte/icons/server';
	import LogOut from '@lucide/svelte/icons/log-out';
	import X from '@lucide/svelte/icons/x';
	import StepUpDialog from '#lib/components/StepUpDialog.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import Brand from '#lib/components/Brand.svelte';
	import { api, session, server } from '#lib/panel.svelte.ts';
	import '../app.css';
	let { children } = $props();
	const links = [
		{ href: '/dashboard', label: 'Dashboard', icon: LayoutDashboard },
		{ href: '/', label: 'Apps', icon: Layers },
		{ href: '/alerts', label: 'Alerts', icon: Bell },
		{ href: '/audit', label: 'Audit log', icon: History },
		{ href: '/backups', label: 'Backups', icon: Database },
		{ href: '/settings', label: 'Settings', icon: Settings }
	];
	const current = $derived(
		links.find((l) => l.href === page.url.pathname || (l.href === '/' && page.params.slug))
	);
	const open = $derived(['/setup', '/login'].includes(page.url.pathname));
	let drawer = $state<HTMLDialogElement>();
	let offline = $state(false);
	let logoutFailed = $state(false);
	let retry = $state(0);
	let host = $state('');
	afterNavigate(() => {
		drawer?.close();
		host = location.hostname;
	});
	$effect(() => {
		void retry;
		const path = page.url.pathname;
		let cancelled = false;
		async function check() {
			offline = false;
			try {
				if (!session.loaded) await session.refresh();
				if (cancelled || session.me || ['/login', '/setup'].includes(path)) return;
				const { data } = await api.GET('/api/setup');
				if (!data) {
					offline = true;
					return;
				}
				if (!cancelled && !session.me) await goto(data?.needed ? '/setup' : '/login');
			} catch {
				offline = true;
			}
		}
		// Re-check when the session expires.
		if (!session.me) void check();
		return () => {
			cancelled = true;
		};
	});
	$effect(() => {
		if (!session.me) {
			server.overview = undefined;
			server.failed = false;
			return;
		}
		let stop = false,
			timer: ReturnType<typeof setTimeout>;
		async function refresh() {
			try {
				const { data } = await api.GET('/api/overview');
				if (!stop) {
					server.overview = data;
					server.failed = !data;
				}
			} catch {
				if (!stop) server.failed = true;
			}
			if (!stop) timer = setTimeout(refresh, 10000);
		}
		void refresh();
		return () => {
			stop = true;
			clearTimeout(timer);
		};
	});
	async function logout() {
		const { response } = await api.POST('/api/auth/logout');
		if (!response.ok && response.status !== 401) {
			logoutFailed = true;
			drawer?.close();
			return;
		}
		logoutFailed = false;
		session.me = null;
		await goto('/login');
	}
</script>

{#snippet sidebar()}
	<div class="flex flex-col h-full overflow-auto bg-forest text-white p-4 pt-6">
		<div class="row px-2 mb-10">
			<Brand /><button
				class="lg:hidden border-none bg-transparent p-1 hover:bg-white/10"
				aria-label="Close menu"
				onclick={() => drawer?.close()}
			>
				<X size={18} />
			</button>
		</div>
		<nav aria-label="Main">
			{#each links as link, i}
				{#if i === 0 || i === 4}<h2
						class="text-[10px] tracking-[.15em] text-[#a2bdb5] uppercase mb-2 px-3"
						class:mt-8={i === 4}
					>
						{i === 0 ? 'Workspace' : 'System'}
					</h2>{/if}
				<a
					href={link.href}
					aria-current={current === link ? 'page' : undefined}
					class="flex items-center gap-3 px-3.5 py-3 rounded-lg mb-1 text-[#c1d4cf] hover:bg-white/10 hover:no-underline aria-[current=page]:bg-lime-active aria-[current=page]:text-forest aria-[current=page]:font-semibold"
				>
					<link.icon size={18} />{link.label}
					{#if link.href === '/alerts' && server.overview?.open_alerts.length}<span
							class="ml-auto rounded-md bg-black/20 px-2 text-xs"
						>
							{server.overview.open_alerts.length}
						</span>{/if}
				</a>
			{/each}
		</nav>
		<div class="flex mt-auto pt-5 border-t border-white/15 items-center gap-3">
			<span class="chip rounded-full">{session.me?.username.slice(0, 2).toUpperCase()}</span>
			<div class="flex-1 min-w-0">
				<strong>{session.me?.username}</strong>
				<div class="text-xs text-[#a2bdb5]">Administrator</div>
			</div>
			<button
				aria-label="Sign out"
				title="Sign out"
				class="border-0 bg-transparent p-2 hover:bg-white/10"
				onclick={logout}
			>
				<LogOut size={18} />
			</button>
		</div>
	</div>
{/snippet}
{#if offline}
	<div class="card m-8">Panel unavailable. <button onclick={() => retry++}>Retry</button></div>
{:else if session.loaded && open}
	<main class="grid min-h-dvh place-items-center bg-forest px-4 py-10">
		<div class="w-full max-w-md min-w-0 stack">
			<div class="text-white mx-auto"><Brand /></div>
			{@render children()}
		</div>
	</main>
{:else if session.me}
	<aside class="hidden lg:block fixed inset-y-0 w-[230px]">{@render sidebar()}</aside>
	<dialog bind:this={drawer} aria-label="Navigation" class="m-0 h-dvh max-h-dvh w-64 p-0 rounded-none">
		{@render sidebar()}
	</dialog>
	<div class="lg:ml-[230px]">
		<header
			class="flex gap-3 items-center h-16 border-b border-line bg-white px-[3.3%] text-[13px] font-medium"
		>
			<button class="plain lg:hidden" aria-label="Open menu" onclick={() => drawer?.showModal()}>
				<Menu size={20} />
			</button>
			<Server size={17} /><span class="truncate max-w-40">{host}</span><span class="text-muted">/</span>
			{#if current}<a href={current.href}>{current.label}</a>{/if}
			{#if page.params.slug}<span class="truncate">/　{page.params.slug}</span>{/if}
			<span class="ml-auto hidden sm:inline">
				<StatusBadge
					ok={server.failed ? false : server.overview ? true : null}
					label={server.failed ? 'Connection lost' : server.overview ? 'Server online' : 'Connecting'}
				/>
			</span>
			<a class="max-sm:ml-auto" aria-label="Alerts" href="/alerts"><Bell size={18} /></a>
		</header>
		<main class="max-w-[1450px] mx-auto px-4 md:px-[3.3%] py-6 md:py-8 stack">
			{#if logoutFailed}<p class="error" role="alert">
					Sign out failed. Check your connection and try again.
				</p>{/if}{#if server.failed}<p role="alert" class="error">
					Server metrics unavailable. Retrying…
				</p>{/if}
			{@render children()}
		</main>
	</div>
{:else}<div class="placeholder m-8" role="status">Loading…</div>{/if}
<StepUpDialog />
