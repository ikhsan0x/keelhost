// Demo answers for the databases and Redis of apps.
import type { Schemas } from '#lib/panel.svelte.ts';
import { MIB, now } from '#lib/demo/data.ts';
import {
	enqueue, fail, ok, record, state, stepUp, withApp,
	type App, type Context, type Handler
} from '#lib/demo/state.ts';

const NAMES = { postgres: 'PostgreSQL', mariadb: 'MariaDB' };

function put(app: App, { body }: Context): Response {
	const { engine = 'postgres', ...b } = body as Schemas['DatabaseBody'];
	const other = app.database && app.database.engine !== engine ? app.database.engine : null;
	if (other) return fail(409, 'conflict', `${app.slug} already has a ${NAMES[other]} database; remove it first`);
	if (app.source.kind === 'template' && engine !== 'mariadb') return fail(409, 'conflict', 'WordPress needs MariaDB');
	const kept = state.leftovers.find((v) => v.database && v.app === app.slug);
	const have = app.database?.size_mib ?? (kept && kept.size_bytes / MIB);
	if (have && have !== b.size_mib) {
		return fail(409, 'conflict', `the data of ${app.slug}'s database is on a volume of ${have} MiB; ask for that size, and make it larger afterwards`);
	}
	app.database = { started_at: null, down: null, dump: null, dump_error: null, used_bytes: null, ...app.database, engine, ...b };
	record('database.apply', app.slug, `${engine}, ${b.size_mib} MiB, memory ${b.memory_mib} MiB`);
	return ok(enqueue('apply_database', app.slug), 202);
}

const withDatabase = (handler: (app: App) => Response): Handler =>
	withApp((app) => (app.database ? handler(app) : fail(409, 'conflict', 'the app has no database')));

function putCache(app: App, { body }: Context): Response {
	const { memory_mib } = body as Schemas['CacheBody'];
	if (memory_mib < 32 || memory_mib > 16384) return fail(400, 'bad_request', 'the memory limit must be 32 to 16384 MiB');
	app.cache = { started_at: null, down: null, ...app.cache, memory_mib };
	record('cache.apply', app.slug, `memory ${memory_mib} MiB`);
	return ok(enqueue('apply_cache', app.slug), 202);
}

export const databaseRoutes: Record<string, Handler> = {
	'PUT /api/apps/{slug}/cache': stepUp(withApp(putCache)),
	'DELETE /api/apps/{slug}/cache': stepUp(
		withApp((app) =>
			app.cache ? ok(enqueue('remove_cache', app.slug), 202) : fail(409, 'conflict', 'the app has no Redis')
		)
	),
	'PUT /api/apps/{slug}/database': stepUp(withApp(put)),
	'DELETE /api/apps/{slug}/database': stepUp(withDatabase((app) => ok(enqueue('remove_database', app.slug), 202))),
	'POST /api/apps/{slug}/database/dump': stepUp(withDatabase((app) => ok(enqueue('dump_database', app.slug), 202))),
	'GET /api/apps/{slug}/database/dump': withDatabase((app) => {
		if (!app.database?.dump) return fail(404, 'not_found', 'not found');
		record('database.dump.read', app.slug);
		return new Response('Keelhost demo: this dump has no real contents.\n', {
			headers: { 'Content-Type': 'application/octet-stream' }
		});
	})
};

/** What a finished job did to the app's database or Redis. */
export function finishServiceJob(app: App, kind: string): void {
	if (kind === 'apply_cache' && app.cache) app.cache.started_at ??= now();
	if (kind === 'remove_cache') app.cache = null;
	const db = app.database;
	if (!db) return;
	const at = now();
	const kept = state.leftovers.find((v) => v.database && v.app === app.slug);
	if (kind === 'apply_database') {
		db.used_bytes ??= kept?.used_bytes ?? 47 * MIB;
		db.started_at ??= at;
		state.leftovers = state.leftovers.filter((v) => v !== kept);
	} else if (kind === 'dump_database') {
		db.dump = { at, bytes: Math.round((db.used_bytes ?? 0) / 9) };
	} else if (kind === 'remove_database') {
		keepDatabaseVolume(app);
		app.database = null;
	}
}

export function keepDatabaseVolume(app: App): void {
	if (!app.database?.started_at) return;
	const { size_mib, used_bytes } = app.database;
	state.leftovers.push({ app: app.slug, database: true, size_bytes: size_mib * MIB, used_bytes: used_bytes ?? 0 });
}
