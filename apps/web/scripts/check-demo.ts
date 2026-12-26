// Checks the static demo (ADR-0014) after `bun run build` and
// `bun run build:demo`:
// - every API operation has a demo handler and every demo handler an operation;
// - every GET answers 200, so each page has data;
// - the panel's own build contains no demo code.
import { readdirSync, readFileSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { answer, routes } from '../src/lib/demo/handlers.ts';

const root = new URL('..', import.meta.url).pathname;
const spec = JSON.parse(readFileSync(join(root, 'src/lib/api/openapi.json'), 'utf8'));
const METHODS = ['get', 'put', 'post', 'delete', 'patch'];
const operations = Object.entries<object>(spec.paths).flatMap(([path, item]) =>
	Object.keys(item)
		.filter((m) => METHODS.includes(m))
		.map((m) => `${m.toUpperCase()} ${path}`)
);

const problems = [
	...operations.filter((o) => !routes[o]).map((o) => `no demo handler for ${o}`),
	...Object.keys(routes)
		.filter((r) => !operations.includes(r))
		.map((r) => `demo handler for an operation the API does not have: ${r}`)
];

const SAMPLE: Record<string, string> = {
	'/api/apps/{slug}/deployments/{id}/build-log': '/api/apps/blog/deployments/48/build-log',
	'/api/apps/{slug}/files/content': '/api/apps/blog/files/content?path=robots.txt',
	'/api/apps/{slug}/files/text': '/api/apps/blog/files/text?path=robots.txt',
	'/api/apps/{slug}/schedules/{id}/runs': '/api/apps/blog/schedules/1/runs',
	'/api/apps/{slug}/schedules/{id}/runs/{run}': '/api/apps/blog/schedules/1/runs/12',
	'/api/assistant/runs/{id}': '/api/assistant/runs/1',
	'/api/jobs/{id}': '/api/jobs/112'
};
for (const operation of operations.filter((o) => o.startsWith('GET '))) {
	const path = operation.slice(4);
	const url = SAMPLE[path] ?? path.replace('{slug}', 'blog');
	const { status } = await answer(new Request(`http://demo.invalid${url}`));
	if (status !== 200) problems.push(`demo ${operation} answered ${status}`);
}

/** Text that only exists in src/lib/demo/. */
const MARKERS = ['Keelhost demo.', 'ghcr.io/acme/shop-api'];
function contains(dir: string, marker: string): boolean {
	return readdirSync(dir).some((name) => {
		const path = join(dir, name);
		if (statSync(path).isDirectory()) return contains(path, marker);
		return /\.(html|js)$/.test(name) && readFileSync(path, 'utf8').includes(marker);
	});
}
for (const marker of MARKERS) {
	if (contains(join(root, 'build'), marker)) problems.push(`the panel build contains demo code: "${marker}"`);
	// Guards the check itself against a marker that was reworded.
	if (!contains(join(root, 'build-demo'), marker)) problems.push(`marker not found in the demo build: "${marker}"`);
}

if (problems.length) {
	for (const p of problems) console.error(p);
	process.exit(1);
}
console.log(`demo: ${operations.length} API operations covered; none of it in the panel build`);
