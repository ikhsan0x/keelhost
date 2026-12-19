// Fails when the built UI uses an inline style the panel's CSP does not
// allow. The CSP (crates/kh-api/src/security.rs) allows one inline style by
// hash: SvelteKit's route announcer. Run after `bun run build`.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';

const root = new URL('..', import.meta.url).pathname;
const rust = readFileSync(join(root, '../../crates/kh-api/src/security.rs'), 'utf8');
const allowed = /SVELTEKIT_ANNOUNCER_STYLE: &str = "([^"]+)";/.exec(rust)?.[1];
if (!allowed) throw new Error('SVELTEKIT_ANNOUNCER_STYLE not found in security.rs');

function files(dir: string): string[] {
	return readdirSync(dir).flatMap((name) => {
		const path = join(dir, name);
		return statSync(path).isDirectory() ? files(path) : /\.(html|js)$/.test(name) ? [path] : [];
	});
}

// style="...", also inside JS strings where the quotes may be escaped.
const pattern = /style=\\?"([^"\\]*)\\?"/g;
const found = new Map<string, string>();
for (const file of files(join(root, 'build'))) {
	for (const m of readFileSync(file, 'utf8').matchAll(pattern)) found.set(m[1], file);
}

const bad = [...found].filter(([style]) => style !== allowed);
if (bad.length) {
	for (const [style, file] of bad) console.error(`not allowed by the CSP: style="${style}" in ${file}`);
	console.error('Move these to a stylesheet, or allow them by hash in crates/kh-api/src/security.rs.');
	process.exit(1);
}
if (!found.has(allowed)) {
	console.error('the SvelteKit announcer style in security.rs no longer matches the bundle; update it');
	process.exit(1);
}
console.log(`inline styles: only the SvelteKit announcer (${found.size} distinct)`);
