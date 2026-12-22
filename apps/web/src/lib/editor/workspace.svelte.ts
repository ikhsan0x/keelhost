import { api, guarded, message, type Schemas } from '#lib/panel.svelte.ts';
import { confirmAction } from '#lib/confirm.svelte.ts';
import { toasts } from '#lib/toast.svelte.ts';
import { MAX_TEXT } from '#lib/files.ts';
import { preferences, pretty, parsers } from './preferences.ts';
import type { Snapshot } from '#lib/code-editor.ts';

type Library = typeof import('#lib/code-editor.ts');
type Source = Schemas['TextFile'];
export const basename = (path: string) => path.split('/').at(-1)!;
export const parent = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf('/')));
export class BufferTab {
	path = $state('');
	text = $state('');
	original = $state('');
	crlf = $state(false);
	wasCRLF = $state(false);
	mode = $state('');
	version = $state<string | null>(null);
	snapshot?: Snapshot;
	dirty = $derived(this.text !== this.original || this.crlf !== this.wasCRLF || this.version === null);
	content = $derived(this.crlf ? this.text.replaceAll('\n', '\r\n') : this.text);
	constructor(path: string, file?: Source) {
		this.path = path;
		if (file) this.reset(file);
	}
	reset(file: Source) {
		this.original = this.text = file.text.replaceAll('\r\n', '\n');
		this.wasCRLF = this.crlf = file.text.includes('\r\n');
		this.version = file.version;
		this.snapshot = undefined;
	}
}
export type Prompt = 'New file' | 'New folder' | 'Save as' | 'Rename';
export class Workspace {
	tabs = $state<BufferTab[]>([]);
	active = $state<BufferTab>(null!);
	editor = $state.raw<ReturnType<Library['mountEditor']>>();
	library = $state.raw<Library>();
	prefs = $state(preferences());
	busy = $state(false);
	conflict = $state(false);
	comparison = $state<{ text: string; server: boolean; crlf: boolean }>();
	prompt = $state<{ kind: Prompt; path: string }>();
	refresh = $state(0);
	revision = $state(0);
	matches = $state<number | null>(null);
	sidebar = $state(false);
	focus = $state(false);
	settings = $state(false);
	help = $state(false);
	report = $state<string[]>([]);
	line = $state(1);
	column = $state(1);
	dirty = $derived(this.tabs.some((t) => t.dirty));
	language = $derived(this.active?.mode || this.library?.languageFor(this.active?.path ?? '') || 'text');
	constructor(
		readonly slug: string,
		first: BufferTab,
		readonly navigate: (path: string) => void,
		readonly exit: () => void
	) {
		this.active = first;
		this.tabs = [first];
	}
	mode(tab: BufferTab) {
		return tab.mode || this.library?.languageFor(tab.path) || 'text';
	}
	async task(fn: () => Promise<void>) {
		if (this.busy) return;
		this.busy = true;
		try {
			await fn();
		} catch (e) {
			toasts.error(e instanceof Error ? e.message : 'Operation failed.');
		} finally {
			this.busy = false;
		}
	}
	async read(path: string) {
		const { data, error } = await api.GET('/api/apps/{slug}/files/text', {
			params: { path: { slug: this.slug }, query: { path } }
		});
		if (!data) throw new Error(message(error));
		return data;
	}
	activate(tab: BufferTab) {
		if (tab === this.active) return;
		if (this.tabs.includes(this.active)) this.active.snapshot = this.editor?.snapshot();
		this.active = tab;
		this.editor?.restore(tab.text, tab.snapshot);
		tab.snapshot = undefined;
		this.navigate(tab.path);
	}
	room() {
		if (this.tabs.length < 10) return true;
		toasts.info('Close a tab first. You can open up to 10 files.');
		return false;
	}
	add(tab: BufferTab) {
		this.tabs.push(tab);
		this.activate(tab);
	}
	async open(path: string) {
		await this.task(async () => {
			const existing = this.tabs.find((t) => t.path === path);
			if (existing) this.activate(existing);
			else if (this.room()) this.add(new BufferTab(path, await this.read(path)));
			if (matchMedia('(max-width: 767px)').matches) this.sidebar = false;
		});
	}
	async close(list: BufferTab[]) {
		if (this.busy) return;
		const unsaved = list.filter((t) => t.dirty);
		if (
			unsaved.length &&
			!(await confirmAction({
				title: 'Discard unsaved changes?',
				body: unsaved.map((t) => t.path).join(', '),
				action: 'Discard changes',
				danger: true
			}))
		)
			return;
		this.tabs = this.tabs.filter((t) => !list.includes(t));
		const last = this.tabs.at(-1);
		if (!last) this.exit();
		else if (list.includes(this.active)) this.activate(last);
	}
	replace(tab: BufferTab, text: string) {
		if (tab.text === text) return;
		if (tab === this.active) this.editor?.replace(text);
		else if (tab.snapshot) {
			const state = tab.snapshot.state;
			tab.snapshot.state = state.update({ changes: { from: 0, to: state.doc.length, insert: text } }).state;
		}
		tab.text = text;
	}
	async format(tab = this.active) {
		const language = this.mode(tab);
		if (!parsers.has(language)) return;
		try {
			this.replace(tab, await pretty(tab.text, language, this.prefs));
		} catch {
			throw new Error('Could not format ' + tab.path + '. Check the syntax.');
		}
	}
	async write(tab: BufferTab, path = tab.path, copy = false) {
		if (this.prefs.format) await this.format(tab);
		if (new TextEncoder().encode(tab.content).length > MAX_TEXT)
			throw new Error('The editor saves up to 1 MiB.');
		const body = { path, text: tab.content, version: copy ? null : tab.version };
		const result = await guarded(() =>
			api.PUT('/api/apps/{slug}/files/text', { params: { path: { slug: this.slug } }, body })
		);
		if (!result.data) {
			if (result.response.status === 409 && body.version) {
				this.activate(tab);
				this.conflict = true;
			}
			throw new Error(message(result.error));
		}
		tab.version = result.data.version;
		tab.original = tab.text;
		tab.wasCRLF = tab.crlf;
		if (copy) {
			tab.path = path;
			this.navigate(path);
		}
		this.refresh++;
	}
	async save(all = false) {
		await this.task(async () => {
			if (!all) {
				await this.write(this.active);
				toasts.success(this.active.path + ' saved.');
				return;
			}
			const results: string[] = [];
			for (const tab of this.tabs.filter((t) => t.dirty)) {
				if (this.conflict) {
					results.push(tab.path + ' — skipped due to conflict');
					continue;
				}
				try {
					await this.write(tab);
					results.push(tab.path + ' — saved');
				} catch (e) {
					results.push(tab.path + ' — ' + message(e));
				}
			}
			this.report = results;
		});
	}
	async reload() {
		await this.task(async () => {
			const tab = this.active;
			if (
				tab.dirty &&
				!(await confirmAction({
					title: 'Reload from server?',
					body: 'All local changes to ' + tab.path + ' will be discarded.',
					action: 'Reload',
					danger: true
				}))
			)
				return;
			tab.reset(await this.read(tab.path));
			this.editor?.restore(tab.text);
			this.revision++;
		});
	}
	async compare(server = false) {
		await this.task(async () => {
			const tab = this.active;
			const fresh = server ? await this.read(tab.path) : null;
			this.comparison = {
				server,
				text: fresh ? fresh.text.replaceAll('\r\n', '\n') : tab.original,
				crlf: fresh ? fresh.text.includes('\r\n') : tab.wasCRLF
			};
		});
	}
	includes(path: string) {
		return this.tabs.some((t) => t.path === path || t.path.startsWith(path + '/'));
	}
	async submit(path: string) {
		const dialog = this.prompt;
		if (!dialog || this.busy) return false;
		let done = false;
		await this.task(async () => {
			if (!path || path.split('/').some((p) => !p || p === '.' || p === '..'))
				throw new Error('Enter a relative path inside this volume.');
			if (this.includes(path)) throw new Error('That path is already open.');
			const from = dialog.path;
			const params = { path: { slug: this.slug } };
			if (dialog.kind === 'New file') {
				if (!this.room()) return;
				this.add(new BufferTab(path));
			} else if (dialog.kind === 'Save as') {
				await this.write(this.active, path, true);
				toasts.success(path + ' saved.');
			} else {
				const result =
					dialog.kind === 'Rename'
						? await guarded(() =>
								api.POST('/api/apps/{slug}/files/rename', { params, body: { from, to: path } })
							)
						: await guarded(() => api.POST('/api/apps/{slug}/files/folder', { params, body: { path } }));
				if (!result.response.ok) throw new Error(message(result.error));
				if (dialog.kind === 'Rename') {
					for (const tab of this.tabs)
						if (tab.path === from || tab.path.startsWith(from + '/'))
							tab.path = path + tab.path.slice(from.length);
					this.navigate(this.active.path);
				}
				this.refresh++;
			}
			done = true;
		});
		return done;
	}
}
