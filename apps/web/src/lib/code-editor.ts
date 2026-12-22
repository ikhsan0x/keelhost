import { basicSetup } from 'codemirror';
import { EditorView } from '@codemirror/view';
import { Compartment, EditorState, type Extension } from '@codemirror/state';
import { StreamLanguage } from '@codemirror/language';
import { openSearchPanel } from '@codemirror/search';
import { undo, redo } from '@codemirror/commands';
import { oneDark } from '@codemirror/theme-one-dark';

const languages: Record<string, () => Promise<Extension>> = {
	javascript: async () => (await import('@codemirror/lang-javascript')).javascript(),
	typescript: async () => (await import('@codemirror/lang-javascript')).javascript({ typescript: true }),
	jsx: async () => (await import('@codemirror/lang-javascript')).javascript({ jsx: true }),
	tsx: async () => (await import('@codemirror/lang-javascript')).javascript({ typescript: true, jsx: true }),
	html: async () => (await import('@codemirror/lang-html')).html(),
	php: async () => (await import('@codemirror/lang-php')).php(),
	css: async () => (await import('@codemirror/lang-css')).css(),
	python: async () => (await import('@codemirror/lang-python')).python(),
	yaml: async () => (await import('@codemirror/lang-yaml')).yaml(),
	json: async () => (await import('@codemirror/lang-json')).json(),
	shell: async () => StreamLanguage.define((await import('@codemirror/legacy-modes/mode/shell')).shell),
	ini: async () =>
		StreamLanguage.define((await import('@codemirror/legacy-modes/mode/properties')).properties),
	toml: async () => StreamLanguage.define((await import('@codemirror/legacy-modes/mode/toml')).toml),
	nginx: async () => StreamLanguage.define((await import('@codemirror/legacy-modes/mode/nginx')).nginx)
};
const aliases = new Map(
	Object.entries({
		js: 'javascript',
		mjs: 'javascript',
		cjs: 'javascript',
		ts: 'typescript',
		htm: 'html',
		py: 'python',
		yml: 'yaml',
		sh: 'shell',
		bash: 'shell',
		env: 'ini',
		properties: 'ini'
	})
);

export function languageFor(name: string) {
	const lower = name.toLowerCase();
	if (lower === 'nginx.conf') return 'nginx';
	if (lower.startsWith('.env.')) return 'ini';
	const suffix = lower.split('.').pop() ?? '';
	const language = aliases.get(suffix) ?? suffix;
	return Object.hasOwn(languages, language) ? language : 'text';
}

export function mountEditor(
	host: HTMLElement,
	doc: string,
	changed: (text: string) => void,
	cursor: (line: number, col: number) => void
) {
	// CodeMirror uses adopted stylesheets inside a shadow root, compatible with the panel CSP.
	const root = host.attachShadow({ mode: 'open' });
	const mode = new Compartment(),
		wrapping = new Compartment(),
		lock = new Compartment(),
		theme = new Compartment();
	const view = new EditorView({
		parent: root,
		root,
		doc,
		extensions: [
			basicSetup,
			mode.of([]),
			theme.of(oneDark),
			wrapping.of([]),
			lock.of([]),
			EditorView.contentAttributes.of({ 'aria-label': 'Text', spellcheck: 'false', autocapitalize: 'off' }),
			EditorView.theme({
				'&': { height: '100%', fontSize: '14px' },
				'.cm-scroller': { overflow: 'auto', fontFamily: 'ui-monospace, monospace', lineHeight: '1.65' },
				'.cm-content': { padding: '12px 0' },
				'.cm-line': { padding: '0 12px' },
				'.cm-gutters': { paddingLeft: '6px' },
				'.cm-panel.cm-search': { padding: '8px' },
				'.cm-panel.cm-search input': { maxWidth: '95%' }
			}),
			EditorView.updateListener.of((u) => {
				if (u.docChanged) changed(u.state.doc.toString());
				if (u.selectionSet || u.docChanged) {
					const pos = u.state.selection.main.head,
						line = u.state.doc.lineAt(pos);
					cursor(line.number, pos - line.from + 1);
				}
			})
		]
	});
	return {
		destroy: () => view.destroy(),
		find: () => openSearchPanel(view),
		undo: () => {
			undo(view);
			view.focus();
		},
		redo: () => {
			redo(view);
			view.focus();
		},
		setMode: (ext: Extension) => view.dispatch({ effects: mode.reconfigure(ext) }),
		load: (id: string) => languages[id]?.() ?? Promise.resolve([]),
		configure: (wrap: boolean, busy: boolean, dark: boolean) =>
			view.dispatch({
				effects: [
					wrapping.reconfigure(wrap ? EditorView.lineWrapping : []),
					lock.reconfigure([EditorState.readOnly.of(busy), EditorView.editable.of(!busy)]),
					theme.reconfigure(dark ? oneDark : [])
				]
			})
	};
}
