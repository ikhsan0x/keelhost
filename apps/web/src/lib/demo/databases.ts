// Demo answers for app databases.
import type { Schemas } from '#lib/panel.svelte.ts';
import { MIB, now } from '#lib/demo/data.ts';
import {
	enqueue, fail, ok, record, state, stepUp, withApp,
	type App, type Context, type Handler
} from '#lib/demo/state.ts';

function put(app: App, { body }: Context): Response {
	const b = body as Schemas['DatabaseBody'];
	const kept = state.leftovers.find((v) => v.database && v.app === app.slug);
	const have = app.database?.size_mib ?? (kept && kept.size_bytes / MIB);
	if (have && have !== b.size_mib) {
		return fail(409, 'conflict', `the data of ${app.slug}'s database is on a volume of ${have} MiB; ask for that size, and make it larger afterwards`);
	}
	app.database = { started_at: null, down: null, dump: null, dump_error: null, used_bytes: null, ...app.database, ...b };
	record('database.apply', app.slug, `${b.size_mib} MiB, memory ${b.memory_mib} MiB`);
	return ok(enqueue('apply_database', app.slug), 202);
}

const withDatabase = (handler: (app: App) => Response): Handler =>
	withApp((app) => (app.database ? handler(app) : fail(409, 'conflict', 'the app has no database')));

export const databaseRoutes: Record<string, Handler> = {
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

/** What a finished job did to the app's database. */
export function finishDatabaseJob(app: App, kind: string): void {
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
