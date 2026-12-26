<script lang="ts">
	import Paged from '#lib/components/Paged.svelte';
	import StatusBadge from '#lib/components/StatusBadge.svelte';
	import BlockDialog from '#lib/components/firewall/BlockDialog.svelte';
	import PortDialog from '#lib/components/firewall/PortDialog.svelte';
	import SshGuard from '#lib/components/firewall/SshGuard.svelte';
	import { confirmAction } from '#lib/confirm.svelte.ts';
	import { portRange, reach, service, type FirewallSettings } from '#lib/firewall.ts';
	import { api, message, type Schemas } from '#lib/panel.svelte.ts';
	import { perform } from '#lib/perform.ts';
	import Ban from '@lucide/svelte/icons/ban';
	import Plus from '@lucide/svelte/icons/plus';

	let view = $state<Schemas['FirewallView'] | null>(null);
	let error = $state('');
	let busy = $state(false);
	let left = $state(0);
	let opening = $state<{ port: number; transport: 'tcp' | 'udp' } | true | null>(null);
	let blocking = $state(false);

	const on = $derived(view?.settings.enabled ?? false);
	const badge = $derived(
		!on ? { label: 'Off', ok: null } : view?.loaded ? { label: 'On', ok: true } : { label: 'Not loaded', ok: false }
	);
	const locked = $derived(busy || !!view?.trial);

	async function load() {
		const { data, error: err } = await api.GET('/api/firewall');
		if (data) view = data;
		error = data ? '' : message(err);
	}

	$effect(() => {
		void load();
	});

	// Counts a trial down. When it ends, the server is back on the earlier rules.
	$effect(() => {
		const trial = view?.trial;
		if (!trial) return;
		const end = Date.now() + trial.seconds_left * 1000;
		const tick = () => {
			left = Math.max(0, Math.ceil((end - Date.now()) / 1000));
			if (left === 0) void load();
		};
		tick();
		const timer = setInterval(tick, 1000);
		return () => clearInterval(timer);
	});

	/**
	 * Every change starts on trial, and the server undoes it unless a
	 * confirmation arrives. For small changes this page confirms at once:
	 * its request goes through the new rules, so its arrival is the proof
	 * that you can still reach the server.
	 */
	async function change(edit: (s: FirewallSettings) => void, done: string, ask = false): Promise<boolean> {
		if (!view) return false;
		const settings = $state.snapshot(view.settings) as FirewallSettings;
		edit(settings);
		busy = true;
		const body = { base: view.revision, settings };
		const tried = await perform(() => api.PUT('/api/firewall', { body }));
		if (tried?.data) view = tried.data;
		const trial = tried?.data?.trial;
		if (trial && !ask) await finish('confirm', trial.trial, done);
		else if (!tried) await load();
		busy = false;
		return !!tried;
	}

	async function finish(how: 'confirm' | 'revert', trial: number, done: string) {
		busy = true;
		const result = await perform(
			() => api.POST(how === 'confirm' ? '/api/firewall/confirm' : '/api/firewall/revert', { body: { trial } }),
			done
		);
		if (result?.data) view = result.data;
		else await load();
		busy = false;
	}

	async function turnOn() {
		if (!view) return;
		const closing = view.listening.filter((p) => !reach(view!, p)).map((p) => `${p.port}/${p.transport}`);
		const ok = await confirmAction({
			title: 'Turn on the firewall?',
			body:
				`SSH (${view.ssh_ports.join(', ')}), 80 and 443 stay open. ` +
				(closing.length
					? `These ports are in use now and will close: ${closing.join(', ')}. Open the ones you need first.`
					: 'Nothing else is in use, so nothing else changes.') +
				' You get two minutes to check that all is well; without your answer the firewall turns off again.',
			action: 'Turn on'
		});
		if (ok) await change((s) => (s.enabled = true), '', true);
	}

	async function turnOff() {
		const ok = await confirmAction({
			title: 'Turn off the firewall?',
			body: 'Every program that listens on this server can be reached from the internet again. Your rules are kept.',
			action: 'Turn off',
			danger: true
		});
		if (ok) await change((s) => (s.enabled = false), 'Firewall turned off.');
	}

	async function closePort(rule: Schemas['OpenPort']) {
		const name = `${portRange(rule)}/${rule.transport}`;
		const ok = await confirmAction({
			title: `Close ${name}?`,
			body: 'Connections that are open through it end right away.',
			action: 'Close port',
			danger: true
		});
		if (!ok) return;
		const same = (r: Schemas['OpenPort']) =>
			r.transport === rule.transport && r.first === rule.first && r.last === rule.last;
		await change((s) => (s.allow = s.allow.filter((r) => !same(r))), `Closed ${name}.`);
	}
</script>

<svelte:head><title>Firewall · Keelhost</title></svelte:head>

<div class="row">
	<div class="flex items-center gap-3">
		<h1>Firewall</h1>
		{#if view}<StatusBadge {...badge} />{/if}
	</div>
	{#if view}
		{#if on}
			<button class="danger" onclick={turnOff} disabled={locked}>Turn off</button>
		{:else}
			<button class="primary" onclick={turnOn} disabled={locked}>Turn on</button>
		{/if}
	{/if}
</div>
<p class="muted -mt-2">
	Decides which ports of this server the internet can reach. SSH and the web ports always stay open; everything else
	is closed unless you open it here.
</p>
{#if error}<p class="error" role="alert">{error}</p>{/if}

{#if view?.trial}
	<section class="card border-amber-200 bg-amber-50" role="status">
		<h2>Does everything still work?</h2>
		<p>
			The new rules are in use. Check your apps and anything else that connects to this server. Without your answer
			the earlier rules come back in <strong>{Math.floor(left / 60)}:{String(left % 60).padStart(2, '0')}</strong>.
		</p>
		<div class="actions border-amber-200">
			<button onclick={() => finish('revert', view!.trial!.trial, 'The earlier rules are back.')} disabled={busy}>
				Undo
			</button>
			<button
				class="primary"
				onclick={() => finish('confirm', view!.trial!.trial, 'Firewall saved.')}
				disabled={busy}
			>
				Keep the new rules
			</button>
		</div>
	</section>
{/if}
{#if view?.ufw && on}
	<p class="card border-amber-200 bg-amber-50">
		ufw is on as well. A port you open here also needs <code>sudo ufw allow</code> on the server.
	</p>
{/if}

{#if view}
	<div class="row">
		<h2>Open ports</h2>
		<button onclick={() => (opening = true)} disabled={locked}><Plus size={16} />Open a port</button>
	</div>
	<div class="sheet">
		<table class="responsive">
			<thead><tr><th>Port</th><th>Protocol</th><th>Who can connect</th><th>Note</th><th></th></tr></thead>
			<tbody>
				<tr>
					<td data-label="Port">{view.ssh_ports.join(', ') || 'Unknown'}</td>
					<td data-label="Protocol">TCP</td>
					<td data-label="Access">Everyone</td>
					<td data-label="Note">
						<span>
							SSH, always open.
							<a href="https://github.com/ikhsan0x/keelhost/blob/main/docs/runbooks/ssh.md" rel="noreferrer" target="_blank">
								Allow keys only</a>
						</span>
					</td>
					<td></td>
				</tr>
				<tr>
					<td data-label="Port">{view.web_ports.join(', ')}</td>
					<td data-label="Protocol">TCP, UDP</td>
					<td data-label="Access">Everyone not blocked</td>
					<td data-label="Note">Your apps, always open</td>
					<td></td>
				</tr>
				{#each view.settings.allow as rule (`${rule.transport}${portRange(rule)}`)}
					<tr>
						<td data-label="Port">{portRange(rule)}</td>
						<td data-label="Protocol">{rule.transport.toUpperCase()}</td>
						<td data-label="Access">{rule.from.join(', ') || 'Everyone'}</td>
						<td data-label="Note">{rule.note}</td>
						<td class="text-right">
							<button class="danger" onclick={() => closePort(rule)} disabled={locked}>Close</button>
						</td>
					</tr>
				{/each}
			</tbody>
		</table>
	</div>

	<div class="row mt-4">
		<h2>Blocked addresses</h2>
		<button onclick={() => (blocking = true)} disabled={locked}><Ban size={16} />Block addresses</button>
	</div>
	{#if view.settings.block.length}
		<div class="sheet">
			<Paged items={view.settings.block} label="Blocked addresses">
				{#snippet children(rows)}
					<table class="responsive">
						<thead><tr><th>Address</th><th>Note</th><th></th></tr></thead>
						<tbody>
							{#each rows as rule (rule.address)}
								<tr>
									<td data-label="Address"><code>{rule.address}</code></td>
									<td data-label="Note">{rule.note}</td>
									<td class="text-right">
										<button
											onclick={() =>
												change(
													(s) => (s.block = s.block.filter((b) => b.address !== rule.address)),
													`Unblocked ${rule.address}.`
												)}
											disabled={locked}
										>
											Unblock
										</button>
									</td>
								</tr>
							{/each}
						</tbody>
					</table>
				{/snippet}
			</Paged>
		</div>
	{:else}<p class="card muted">Nobody is blocked.</p>{/if}

	<SshGuard />

	<h2 class="mt-4">In use on this server</h2>
	<div class="sheet">
		<Paged items={view.listening} label="Ports in use">
			{#snippet children(rows)}
				<table class="responsive">
					<thead><tr><th>Port</th><th>Protocol</th><th>From the internet</th><th></th></tr></thead>
					<tbody>
						{#each rows as port (`${port.transport}${port.port}`)}
							{@const through = reach(view!, port)}
							<tr>
								<td data-label="Port">
									<span>
										{port.port}
										{#if service(port.port)}<span class="muted">usually {service(port.port)}</span>{/if}
									</span>
								</td>
								<td data-label="Protocol">{port.transport.toUpperCase()}</td>
								<td data-label="Internet">
									{#if !on && (!through || through.rule?.from.length)}
										<StatusBadge label="Open, the firewall is off" ok={false} />
									{:else if !through}<StatusBadge label="Closed" ok={null} />
									{:else}
										<StatusBadge
											label={through.rule?.from.length ? 'Open to the addresses you named' : 'Open'}
											ok={true}
										/>
									{/if}
								</td>
								<td class="text-right">
									{#if !through}
										<button
											onclick={() => (opening = { port: port.port, transport: port.transport })}
											disabled={locked}
										>
											{on ? 'Open' : 'Keep open'}
										</button>
									{/if}
								</td>
							</tr>
						{/each}
					</tbody>
				</table>
			{/snippet}
		</Paged>
	</div>
	<p class="muted">
		Programs that only answer on the server itself are not listed. If you ever lock yourself out, run
		<code>sudo keel firewall off</code> from your provider's console.
	</p>
{:else if !error}<div class="placeholder" role="status">Loading firewall…</div>{/if}

{#if opening}
	<PortDialog
		initial={opening === true ? undefined : opening}
		onclose={() => (opening = null)}
		onsave={(rule) => change((s) => s.allow.push(rule), `Port ${portRange(rule)}/${rule.transport} saved.`)}
	/>
{/if}
{#if blocking}
	<BlockDialog
		onclose={() => (blocking = false)}
		onsave={(rules) => change((s) => s.block.push(...rules), rules.length > 1 ? 'Addresses blocked.' : 'Address blocked.')}
	/>
{/if}
