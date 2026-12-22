import {
	lineNumbers,
	highlightActiveLine,
	highlightActiveLineGutter,
	highlightWhitespace,
	keymap,
	drawSelection,
	rectangularSelection,
	highlightSpecialChars,
	dropCursor
} from '@codemirror/view';
import {
	bracketMatching,
	foldGutter,
	foldAll,
	unfoldAll,
	foldKeymap,
	indentOnInput,
	indentUnit,
	syntaxHighlighting,
	defaultHighlightStyle
} from '@codemirror/language';
import {
	history,
	defaultKeymap,
	historyKeymap,
	selectAll,
	copyLineDown,
	deleteLine,
	moveLineUp,
	moveLineDown,
	toggleComment,
	indentMore,
	indentLess
} from '@codemirror/commands';
import {
	closeBrackets,
	closeBracketsKeymap,
	completionKeymap,
	autocompletion
} from '@codemirror/autocomplete';
import { gotoLine, searchKeymap, highlightSelectionMatches } from '@codemirror/search';
import type { Preferences } from './editor/preferences.ts';
import { EditorView } from '@codemirror/view';
import { Compartment, EditorState, type Extension } from '@codemirror/state';
import { StreamLanguage } from '@codemirror/language';
import { openSearchPanel, getSearchQuery, searchPanelOpen } from '@codemirror/search';
import { undo, redo } from '@codemirror/commands';
import { oneDark } from '@codemirror/theme-one-dark';

const languages: Record<string, () => Promise<Extension>> = {
	sql: async () => (await import('@codemirror/lang-sql')).sql(),
	markdown: async () => (await import('@codemirror/lang-markdown')).markdown(),
	xml: async () => (await import('@codemirror/lang-xml')).xml(),
	dockerfile: async () =>
		StreamLanguage.define((await import('@codemirror/legacy-modes/mode/dockerfile')).dockerFile),
	apache: async () =>
		StreamLanguage.define({
			token(stream) {
				if (stream.eatSpace()) return null;
				if (stream.match(/^#.*/)) return 'comment';
				if (stream.match(/^<[^>]+>/)) return 'tag';
				if (stream.match(/^"[^"]*"/)) return 'string';
				const start = stream.sol() || !stream.string.slice(0, stream.pos).trim();
				stream.eatWhile(/[^\s]/);
				return start ? 'keyword' : null;
			}
		}),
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
		md: 'markdown',
		svg: 'xml',
		htaccess: 'apache',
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
	const lower = name.split('/').at(-1)!.toLowerCase();
	if (lower === 'nginx.conf') return 'nginx';
	if (lower.startsWith('.env.')) return 'ini';
	const suffix = lower.split('.').pop() ?? '';
	const language = aliases.get(suffix) ?? suffix;
	return Object.hasOwn(languages, language) ? language : 'text';
}

export const modes = ['text', ...Object.keys(languages).sort()];
export const commands = {
	Undo: undo,
	Redo: redo,
	'Find & replace': openSearchPanel,
	'Go to line': gotoLine,
	'Select all': selectAll,
	'Duplicate line': copyLineDown,
	'Delete line': deleteLine,
	'Move line up': moveLineUp,
	'Move line down': moveLineDown,
	'Toggle comment': toggleComment,
	Indent: indentMore,
	Outdent: indentLess,
	'Fold all': foldAll,
	'Unfold all': unfoldAll
};
function features(p: Preferences, dark: boolean) {
	return [
		EditorView.theme({ '&': { fontSize: p.font + 'px' } }),
		dark ? oneDark : [],
		p.wrap ? EditorView.lineWrapping : [],
		EditorState.tabSize.of(p.size),
		indentUnit.of(p.tabs ? '\t' : ' '.repeat(p.size)),
		p.numbers ? lineNumbers() : [],
		p.active ? [highlightActiveLine(), highlightActiveLineGutter()] : [],
		p.spaces ? highlightWhitespace() : [],
		p.brackets ? bracketMatching() : [],
		p.close ? closeBrackets() : [],
		p.complete ? autocompletion() : [],
		p.folds ? foldGutter() : []
	];
}
export type Snapshot = { state: EditorState; top: number; left: number };
export function mountEditor(
	host: HTMLElement,
	doc: string,
	changed: (text: string) => void,
	cursor: (line: number, col: number) => void,
	matches: (n: number | null) => void
) {
	const root = host.attachShadow({ mode: 'open' });
	const mode = new Compartment(),
		settings = new Compartment(),
		lock = new Compartment();
	function position(state: EditorState) {
		const pos = state.selection.main.head,
			line = state.doc.lineAt(pos);
		cursor(line.number, pos - line.from + 1);
	}
	let timer: ReturnType<typeof setTimeout> | undefined;
	function countMatches(state: EditorState) {
		clearTimeout(timer);
		const query = getSearchQuery(state);
		if (!searchPanelOpen(state) || !query.valid || !query.search) {
			matches(null);
			return;
		}
		timer = setTimeout(() => {
			const cursor = query.getCursor(state);
			let total = 0;
			while (total <= 1000 && !cursor.next().done) total++;
			matches(total);
		}, 150);
	}
	const extensions = [
		history(),
		highlightSpecialChars(),
		drawSelection(),
		dropCursor(),
		rectangularSelection(),
		EditorState.allowMultipleSelections.of(true),
		indentOnInput(),
		highlightSelectionMatches(),
		syntaxHighlighting(defaultHighlightStyle, { fallback: true }),
		keymap.of([
			...closeBracketsKeymap,
			...defaultKeymap,
			...searchKeymap,
			...historyKeymap,
			...foldKeymap,
			...completionKeymap
		]),
		mode.of([]),
		settings.of([]),
		lock.of([]),
		EditorView.contentAttributes.of({ 'aria-label': 'Text', spellcheck: 'false', autocapitalize: 'off' }),
		EditorView.theme({
			'&': { height: '100%' },
			'.cm-scroller': { overflow: 'auto', fontFamily: 'ui-monospace, monospace', lineHeight: '1.65' },
			'.cm-content': { padding: '12px 0' },
			'.cm-line': { padding: '0 12px' },
			'.cm-gutters': { paddingLeft: '6px' },
			'.cm-panel.cm-search': { padding: '8px' },
			'.cm-panel.cm-search input': { maxWidth: '95%' }
		}),
		EditorView.updateListener.of((u) => {
			if (
				u.docChanged ||
				getSearchQuery(u.startState) !== getSearchQuery(u.state) ||
				searchPanelOpen(u.startState) !== searchPanelOpen(u.state)
			)
				countMatches(u.state);
			if (u.docChanged) changed(u.state.doc.toString());
			if (u.selectionSet || u.docChanged) position(u.state);
		})
	];
	const view = new EditorView({ parent: root, root, doc, extensions });
	function replace(text: string) {
		if (text !== view.state.doc.toString())
			view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: text }, userEvent: 'input' });
	}
	async function command(name: string) {
		const state = view.state;
		const { from, to, empty } = state.selection.main;
		const selected = state.sliceDoc(from, to);
		if (Object.hasOwn(commands, name)) commands[name as keyof typeof commands](view);
		else if (name === 'Trim trailing whitespace') replace(state.doc.toString().replace(/[ \t]+$/gm, ''));
		else if (name === 'Paste') {
			const value = await navigator.clipboard.readText();
			if (view.state === state) view.dispatch(state.replaceSelection(value));
		} else if (!empty) {
			if (name === 'Copy' || name === 'Cut') {
				await navigator.clipboard.writeText(selected);
				if (name === 'Cut' && view.state === state) view.dispatch(state.replaceSelection(''));
			} else if (name === 'Uppercase' || name === 'Lowercase')
				view.dispatch(
					state.replaceSelection(name === 'Uppercase' ? selected.toUpperCase() : selected.toLowerCase())
				);
		}
		if (name !== 'Go to line' && name !== 'Find & replace') view.focus();
	}
	return {
		destroy: () => {
			clearTimeout(timer);
			view.destroy();
		},
		command,
		replace,
		snapshot: (): Snapshot => ({
			state: view.state,
			top: view.scrollDOM.scrollTop,
			left: view.scrollDOM.scrollLeft
		}),
		restore: (text: string, snapshot?: Snapshot) => {
			view.setState(snapshot?.state ?? EditorState.create({ doc: text, extensions }));
			position(view.state);
			countMatches(view.state);
			view.scrollDOM.scrollTo(snapshot?.left ?? 0, snapshot?.top ?? 0);
		},
		setMode: (ext: Extension) => view.dispatch({ effects: mode.reconfigure(ext) }),
		load: (id: string) => (Object.hasOwn(languages, id) ? languages[id]!() : Promise.resolve([])),
		configure: (prefs: Preferences, busy: boolean, dark: boolean) =>
			view.dispatch({
				effects: [
					settings.reconfigure(features(prefs, dark)),
					lock.reconfigure([EditorState.readOnly.of(busy), EditorView.editable.of(!busy)])
				]
			})
	};
}
