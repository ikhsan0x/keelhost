<script lang="ts">
	import type { Workspace } from './workspace.svelte.ts';
	import { parsers } from './preferences.ts';
	import { toasts } from '#lib/toast.svelte.ts';
	import Save from '@lucide/svelte/icons/save';
	import Undo from '@lucide/svelte/icons/undo-2';
	import Redo from '@lucide/svelte/icons/redo-2';
	import Search from '@lucide/svelte/icons/search';
	import Compare from '@lucide/svelte/icons/git-compare';
	import Format from '@lucide/svelte/icons/braces';
	import Panel from '@lucide/svelte/icons/panel-left';
	import Settings from '@lucide/svelte/icons/settings';
	import Maximize from '@lucide/svelte/icons/maximize';
	import Sun from '@lucide/svelte/icons/sun';
	import Moon from '@lucide/svelte/icons/moon';
	import Arrow from '@lucide/svelte/icons/arrow-left';
	import Chevron from '@lucide/svelte/icons/chevron-down';
	let {
		ws,
		full,
		folder,
		save,
		back,
		pick
	}: { ws: Workspace; full: boolean; folder: string; save: () => void; back: () => void; pick: () => void } =
		$props();
	let menu = $state('');
	let bar: HTMLDivElement;
	const tab = $derived(ws.active);
	const groups = {
		File: [
			'New file',
			'New folder',
			'Upload',
			'Save',
			'Save as',
			'Save all',
			'Reload',
			'Download',
			'Rename',
			'Close tab',
			'Close others',
			'Close all'
		],
		Edit: [
			'Undo',
			'Redo',
			'Cut',
			'Copy',
			'Paste',
			'Find & replace',
			'Go to line',
			'Duplicate line',
			'Delete line',
			'Move line up',
			'Move line down',
			'Toggle comment',
			'Indent',
			'Outdent'
		],
		Selection: ['Select all', 'Uppercase', 'Lowercase'],
		View: ['Explorer', 'Word wrap', 'Fold all', 'Unfold all', 'Focus mode', 'Fullscreen', 'Preferences'],
		Tools: ['Format document', 'Trim trailing whitespace', 'Compare changes', 'Compare with server'],
		Help: ['Keyboard shortcuts']
	};
	const shortcuts: Record<string, string> = {
		Save: 'Ctrl+S',
		'Save as': 'Ctrl+Shift+S',
		'Save all': 'Ctrl+Alt+S',
		Rename: 'F2',
		'Find & replace': 'Ctrl+F',
		'Go to line': 'Ctrl+Alt+G',
		Undo: 'Ctrl+Z',
		Redo: 'Ctrl+Y'
	};
	const actions: Record<string, () => unknown> = {
		'New file': () => (ws.prompt = { kind: 'New file', path: folder }),
		'New folder': () => (ws.prompt = { kind: 'New folder', path: folder }),
		Upload: () => {
			ws.sidebar = true;
			pick();
		},
		Save: () => save(),
		'Save as': () => (ws.prompt = { kind: 'Save as', path: tab.path }),
		'Save all': () => ws.save(true),
		Reload: () => ws.reload(),
		Download: () => {
			const link = document.createElement('a');
			link.href = URL.createObjectURL(new Blob([tab.content], { type: 'application/octet-stream' }));
			link.download = tab.path.split('/').at(-1) || 'file.txt';
			link.click();
			setTimeout(() => URL.revokeObjectURL(link.href), 60000);
		},
		Rename: () => (ws.prompt = { kind: 'Rename', path: tab.path }),
		'Close tab': () => ws.close([tab]),
		'Close others': () => ws.close(ws.tabs.filter((t) => t !== tab)),
		'Close all': () => ws.close(ws.tabs),
		Explorer: () => {
			ws.focus = false;
			ws.sidebar = !ws.sidebar;
		},
		'Word wrap': () => (ws.prefs.wrap = !ws.prefs.wrap),
		'Focus mode': () => (ws.focus = !ws.focus),
		Fullscreen: () =>
			document.fullscreenElement ? document.exitFullscreen() : document.documentElement.requestFullscreen(),
		Preferences: () => (ws.settings = true),
		'Format document': () => ws.task(() => ws.format()),
		'Compare changes': () => ws.compare(),
		'Compare with server': () => ws.compare(true),
		'Keyboard shortcuts': () => (ws.help = true)
	};
	function disabled(key: string) {
		if (ws.busy || !ws.editor) return true;
		if (key === 'Save') return !tab.dirty;
		if (key === 'Save all') return !ws.dirty;
		if (key === 'Format document') return !parsers.has(ws.language);
		if (['Reload', 'Compare with server', 'Rename'].includes(key)) return !tab.version;
		return false;
	}
	async function run(key: string) {
		menu = '';
		if (disabled(key)) return;
		try {
			if (actions[key]) await actions[key]();
			else await ws.editor?.command(key);
		} catch {
			toasts.error('This action is unavailable. Check your browser permissions.');
		}
	}
	function shortcut(e: KeyboardEvent) {
		if (e.key === 'Escape') {
			menu = '';
			ws.focus = false;
			return;
		}
		const dialog = document.activeElement?.closest('dialog');
		if (dialog && !dialog.contains(bar)) return;
		const key =
			e.key === 'F2'
				? 'Rename'
				: (e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 's'
					? e.shiftKey
						? 'Save as'
						: e.altKey
							? 'Save all'
							: 'Save'
					: '';
		if (key && (full || key === 'Save')) {
			e.preventDefault();
			void run(key);
		}
	}
</script>

<svelte:window
	onkeydown={shortcut}
	onpointerdown={(e) => {
		if (!bar?.contains(e.target as Node)) menu = '';
	}}
/>
<div bind:this={bar} class="bg-white border-b border-line">
	{#if full && !ws.focus}
		<div class="row px-3 py-2 gap-2">
			<div class="flex gap-2 items-center min-w-0">
				<button class="plain" title="Back to files" aria-label="Back to files" onclick={back}>
					<Arrow size={17} />
				</button>
				<h1 class="text-sm font-semibold truncate">
					{ws.slug} <span class="text-muted font-normal">/ File editor</span>
				</h1>
			</div>
			<div class="flex items-center gap-1">
				<button class="plain px-2" disabled={disabled('Save all')} onclick={() => run('Save all')}>
					Save all
				</button>
				<button class="plain" aria-label="Fullscreen" title="Fullscreen" onclick={() => run('Fullscreen')}>
					<Maximize size={16} />
				</button>
				<button
					class="plain"
					aria-label="Preferences"
					title="Preferences"
					onclick={() => (ws.settings = true)}
				>
					<Settings size={17} />
				</button>
			</div>
		</div>
		<div class="relative border-t border-line">
			<div class="flex gap-1 px-2 overflow-x-auto">
				{#each Object.keys(groups) as key}
					<button
						class="plain text-ink px-2 py-1.5"
						class:bg-canvas={menu === key}
						aria-expanded={menu === key}
						onclick={() => (menu = menu === key ? '' : key)}
					>
						{key}<Chevron size={12} />
					</button>
				{/each}
			</div>
			{#if menu}
				<div
					class="absolute z-30 top-full left-2 p-1.5 bg-white shadow-xl rounded-xl border border-line w-64 max-h-[60dvh] overflow-auto"
				>
					{#each groups[menu as keyof typeof groups] as key}
						<button
							class="plain w-full justify-between p-2 text-ink hover:bg-canvas"
							disabled={disabled(key)}
							onclick={() => run(key)}
						>
							{key}<small class="text-muted">{shortcuts[key] ?? ''}</small>
						</button>
					{/each}
				</div>{/if}
		</div>
	{/if}
	<div class="flex items-center flex-wrap gap-1 px-2 sm:px-3 py-2 bg-canvas">
		{#if full}
			{#if ws.focus}<button class="plain" onclick={() => (ws.focus = false)}>Exit focus</button>
			{:else}<button class="plain" title="Explorer" aria-label="Explorer" onclick={() => run('Explorer')}>
					<Panel size={18} />
				</button>{/if}
			<button class="primary py-1.5 px-3" title="Save (Ctrl+S)" disabled={disabled('Save')} onclick={save}>
				<Save size={15} />{ws.busy ? 'Working…' : 'Save'}
			</button>
			<button class="plain max-sm:hidden" onclick={() => run('Save as')}>Save as</button>
		{/if}
		{#each [['Undo', Undo], ['Redo', Redo], ['Find & replace', Search], ['Format document', Format], ['Compare changes', Compare]] as pair}
			{@const key = String(pair[0])}
			{@const Icon = pair[1] as typeof Undo}
			{#if full || key !== 'Compare changes'}
				<button
					type="button"
					class="plain hover:bg-emerald-100"
					aria-label={key}
					title={key}
					disabled={disabled(key)}
					onclick={() => run(key)}
				>
					<Icon size={16} />{#if key === 'Find & replace'}<span class="max-lg:hidden">
							Find & replace
						</span>{#if ws.matches !== null}<span aria-live="polite">
								{ws.matches > 1000 ? '1000+' : ws.matches}
							</span>{/if}{:else if key === 'Format document'}<span class="max-lg:hidden">
							Format
						</span>{:else if key === 'Compare changes'}<span class="max-lg:hidden">Compare</span>{/if}
				</button>{/if}
		{/each}
		<div class="ml-auto flex items-center gap-2">
			<label><input type="checkbox" bind:checked={ws.prefs.wrap} />Word wrap</label>
			<button
				type="button"
				class="plain"
				aria-label="Toggle dark theme"
				onclick={() => (ws.prefs.theme = ws.prefs.theme === 'dark' ? 'light' : 'dark')}
			>
				{#if ws.prefs.theme === 'dark'}<Sun size={16} />{:else}<Moon size={16} />{/if}
			</button>
		</div>
	</div>
</div>
