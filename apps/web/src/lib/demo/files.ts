// Demo answers for the file manager: a small tree per app, kept in memory.
import type { Schemas } from '#lib/panel.svelte.ts';
import { DAY, HOUR, MIB, now } from '#lib/demo/data.ts';
import { done, fail, notFound, ok, record, stepUp, withApp, type App, type Context, type Handler } from '#lib/demo/state.ts';

/** `size` stands in for contents nobody would want in a demo. */
type Node = { dir: boolean; bytes: Uint8Array<ArrayBuffer>; size?: number; modified: number; version: number };
type Tree = Map<string, Node>;

const encode = (text: string) => new TextEncoder().encode(text);
const file = (text: string, age: number): Node => ({
	dir: false,
	bytes: encode(text),
	modified: now() - age,
	version: 1
});
const large = (size: number, age: number): Node => ({ ...file('', age), size });
const folder = (age = 0): Node => ({ ...file('', age), dir: true });

const trees = new Map<string, Tree>([
	[
		'blog',
		new Map([
			['config', folder(9 * DAY)],
			['config/site.yml', file('title: Acme blog\nurl: https://blog.example.com\nposts_per_page: 10\n', 9 * DAY)],
			['uploads', folder(2 * DAY)],
			['uploads/2026', folder(2 * DAY)],
			['uploads/2026/team-photo.jpg', large(2.4 * MIB, 2 * DAY)],
			['uploads/2026/launch.mp4', large(86 * MIB, 6 * DAY)],
			['uploads/logo.svg', file('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><path d="M0 0h8v8z"/></svg>\n', 30 * DAY)],
			['blog.db', large(412 * MIB, HOUR)],
			['robots.txt', file('User-agent: *\nAllow: /\n', 30 * DAY)]
		])
	],
	[
		'status',
		new Map([
			['history', folder(HOUR)],
			['history/2026-11.json', large(18 * MIB, 20 * DAY)],
			['history/2026-12.json', large(11 * MIB, HOUR)],
			['checks.json', file('[\n  { "name": "Website", "every": "60s" },\n  { "name": "API", "every": "30s" }\n]\n', 12 * DAY)]
		])
	]
]);

const conflict = (message: string) => fail(409, 'conflict', message);
const parent = (path: string) => path.slice(0, Math.max(0, path.lastIndexOf('/')));
const inside = (path: string, dir: string) => !dir || path.startsWith(dir + '/');

const valid = (path: string) =>
	path.length <= 1024 &&
	path.split('/').every((n) => n !== '' && n !== '.' && n !== '..' && encode(n).length <= 255 && !/\p{Cc}/u.test(n));

/** Runs `handler` with the files of an app that has a volume. */
function withFiles(handler: (tree: Tree, app: App, c: Context) => Response): Handler {
	return withApp((app, c) => {
		if (!app.volume) return conflict('the app has no volume');
		if (!app.volume.mounted) return fail(502, 'upstream', 'the volume is not mounted');
		if (!trees.has(app.slug)) trees.set(app.slug, new Map());
		return handler(trees.get(app.slug)!, app, c);
	});
}

/** Why nothing can be put at `path`, if so. */
function refusal(tree: Tree, path: string): Response | null {
	if (!valid(path)) return fail(400, 'bad_request', `invalid path in the volume "${path}"`);
	const above = parent(path);
	if (above && !tree.has(above)) return notFound();
	if (above && !tree.get(above)!.dir) return conflict('part of the path is not a directory');
	return null;
}

function list(tree: Tree, _app: App, { query }: Context): Response {
	const at = query.get('path') ?? '';
	if (at && !tree.has(at)) return notFound();
	if (at && !tree.get(at)!.dir) return conflict('part of the path is not a directory');
	const entries = [...tree]
		.filter(([path]) => parent(path) === at)
		.map(([path, n]) => ({
			name: path.slice(path.lastIndexOf('/') + 1),
			kind: n.dir ? ('dir' as const) : ('file' as const),
			size: n.size ?? n.bytes.length,
			modified: n.modified
		}))
		.sort((a, b) => a.kind.localeCompare(b.kind) || (a.name < b.name ? -1 : 1));
	return ok({ entries, next: null, incomplete: false } satisfies Schemas['FileList']);
}

function readable(tree: Tree, app: App, path: string): Node | Response {
	const node = tree.get(path);
	if (!node) return notFound();
	if (node.dir) return conflict('that is a directory');
	record('app.file.read', app.slug, path);
	return node;
}

function read(tree: Tree, app: App, { query }: Context): Response {
	const node = readable(tree, app, query.get('path') ?? '');
	if (node instanceof Response) return node;
	const body = node.size ? encode('Keelhost demo: this file has no real contents.\n') : node.bytes;
	return new Response(body, { headers: { 'Content-Type': 'application/octet-stream' } });
}

function readText(tree: Tree, app: App, { query }: Context): Response {
	const node = readable(tree, app, query.get('path') ?? '');
	if (node instanceof Response) return node;
	const text = new TextDecoder().decode(node.bytes);
	if (node.size || text.includes('\ufffd') || text.includes('\0')) {
		return conflict('this is not a text file; download it instead');
	}
	return ok({ text, version: String(node.version) } satisfies Schemas['TextFile']);
}

/** Stores a file; `version` is the one an edit is based on. */
function write(tree: Tree, app: App, path: string, bytes: Node['bytes'], replace: boolean, version?: string | null) {
	const refused = refusal(tree, path);
	if (refused) return refused;
	const old = tree.get(path);
	if (version && !old) return notFound();
	if (version && String(old!.version) !== version) return conflict('the file changed since it was opened');
	if (old && !version && !replace) return conflict('something with that name already exists');
	if (old?.dir) return conflict('only regular files can be replaced');
	const node = { dir: false, bytes, modified: now(), version: (old?.version ?? 0) + 1 };
	tree.set(path, node);
	record('app.file.write', app.slug, path);
	return node;
}

function save(tree: Tree, app: App, { body }: Context): Response {
	const b = body as Schemas['SaveText'];
	const saved = write(tree, app, b.path, encode(b.text), false, b.version);
	return saved instanceof Response ? saved : ok({ version: String(saved.version) } satisfies Schemas['SavedFile']);
}

function put(tree: Tree, app: App, { query, body }: Context): Response {
	const bytes = (body as Node['bytes'] | undefined) ?? encode('');
	const saved = write(tree, app, query.get('path') ?? '', bytes, query.get('replace') === 'true');
	return saved instanceof Response ? saved : done();
}

function makeFolder(tree: Tree, app: App, { body }: Context): Response {
	const { path } = body as Schemas['NewFolder'];
	const refused = refusal(tree, path);
	if (refused) return refused;
	if (tree.has(path)) return conflict('something with that name already exists');
	tree.set(path, folder());
	record('app.file.mkdir', app.slug, path);
	return done();
}

function rename(tree: Tree, app: App, { body }: Context): Response {
	const { from, to } = body as Schemas['RenameFile'];
	if (!tree.has(from)) return notFound();
	const refused = refusal(tree, to);
	if (refused) return refused;
	if (tree.has(to)) return conflict('something with that name already exists');
	if (inside(to, from)) return conflict('a directory cannot be moved into itself');
	for (const [path, node] of [...tree]) {
		if (path !== from && !inside(path, from)) continue;
		tree.delete(path);
		tree.set(to + path.slice(from.length), node);
	}
	record('app.file.rename', app.slug, `${from} -> ${to}`);
	return done();
}

function remove(tree: Tree, app: App, { query }: Context): Response {
	const at = query.get('path') ?? '';
	if (!at) return fail(400, 'bad_request', 'the path is empty');
	if (!tree.has(at)) return notFound();
	const below = [...tree.keys()].filter((path) => inside(path, at));
	if (below.length && query.get('recursive') !== 'true') return conflict('the directory is not empty');
	for (const path of [at, ...below]) tree.delete(path);
	record('app.file.remove', app.slug, at);
	return done();
}

export const fileRoutes: Record<string, Handler> = {
	'GET /api/apps/{slug}/files': withFiles(list),
	'DELETE /api/apps/{slug}/files': stepUp(withFiles(remove)),
	'GET /api/apps/{slug}/files/content': withFiles(read),
	'PUT /api/apps/{slug}/files/content': stepUp(withFiles(put)),
	'GET /api/apps/{slug}/files/text': withFiles(readText),
	'PUT /api/apps/{slug}/files/text': stepUp(withFiles(save)),
	'POST /api/apps/{slug}/files/folder': stepUp(withFiles(makeFolder)),
	'POST /api/apps/{slug}/files/rename': stepUp(withFiles(rename))
};
