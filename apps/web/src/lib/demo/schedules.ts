// Demo answers for schedules and automatic deploys.
import type { Schemas } from '#lib/panel.svelte.ts';
import { nextRun, now, type DemoSchedule } from '#lib/demo/data.ts';
import {
	done, fail, live, notFound, ok, record, startRun, state, stepUp, view, withApp,
	type App, type Context, type Handler
} from '#lib/demo/state.ts';

function scheduleView({ app: _app, runs, ...rest }: DemoSchedule): Schemas['TaskScheduleView'] {
	const last = runs[0];
	if (!last) return { ...rest, last_run: null };
	const { lines: _lines, truncated: _truncated, ...last_run } = last;
	return { ...rest, last_run };
}

const ofApp = (app: App) => state.schedules.filter((s) => s.app === app.slug);

function withSchedule(handler: (s: DemoSchedule, app: App, c: Context) => Response): Handler {
	return withApp((app, c) => {
		const found = ofApp(app).find((s) => String(s.id) === c.params.id);
		return found ? handler(found, app, c) : notFound();
	});
}

/** Checks a body as the panel does; a string says what is wrong with it. */
function check(app: App, b: Schemas['TaskScheduleBody'], id?: number): string | null {
	if (!b.name.trim()) return 'the name must have 1 to 64 characters';
	if (!b.command[0] || /\s/.test(b.command[0])) {
		return 'the program must not contain spaces; put each argument in its own list entry';
	}
	if (nextRun(b.cron, now()) === null) return `${JSON.stringify(b.cron)} is not a valid schedule`;
	if (ofApp(app).some((s) => s.name === b.name.trim() && s.id !== id)) {
		return `a schedule named ${b.name.trim()} already exists`;
	}
	return null;
}

function settings(b: Schemas['TaskScheduleBody']) {
	return { ...b, name: b.name.trim(), next_run_at: b.enabled ? nextRun(b.cron, now()) : null };
}

export const scheduleRoutes: Record<string, Handler> = {
	'PUT /api/apps/{slug}/auto-deploy': stepUp(
		withApp((app, { body }) => {
			if (app.source.kind === 'oci_image') {
				return fail(409, 'conflict', 'only an app from a Git repository can deploy new commits');
			}
			const { enabled } = body as Schemas['AutoDeployBody'];
			app.auto_deploy = { enabled, checked_at: app.auto_deploy?.checked_at ?? null, error: null };
			record('app.auto_deploy.set', app.slug, enabled ? 'on' : 'off');
			return ok(view(app));
		})
	),
	'GET /api/apps/{slug}/schedules': withApp((app) => ok(ofApp(app).map(scheduleView))),
	'POST /api/apps/{slug}/schedules': stepUp(
		withApp((app, { body }) => {
			const b = body as Schemas['TaskScheduleBody'];
			const wrong = check(app, b);
			if (wrong) return fail(400, 'bad_request', wrong);
			const id = Math.max(0, ...state.schedules.map((s) => s.id)) + 1;
			const created = { id, app: app.slug, ...settings(b), runs: [] };
			state.schedules.push(created);
			record('schedule.create', app.slug, created.name);
			return ok(scheduleView(created), 201);
		})
	),
	'PUT /api/apps/{slug}/schedules/{id}': stepUp(
		withSchedule((s, app, { body }) => {
			const b = body as Schemas['TaskScheduleBody'];
			const wrong = check(app, b, s.id);
			if (wrong) return fail(400, 'bad_request', wrong);
			Object.assign(s, settings(b));
			record('schedule.update', app.slug, s.name);
			return ok(scheduleView(s));
		})
	),
	'DELETE /api/apps/{slug}/schedules/{id}': stepUp(
		withSchedule((s, app) => {
			state.schedules = state.schedules.filter((x) => x !== s);
			record('schedule.delete', app.slug, s.name);
			return done();
		})
	),
	'POST /api/apps/{slug}/schedules/{id}/run': stepUp(
		withSchedule((s, app) => {
			if (!live(app)) return fail(409, 'conflict', 'the app has no live deployment to run it in');
			if (s.runs[0]?.state === 'running') return fail(409, 'conflict', 'the previous run has not ended');
			startRun(s, 'manual', now());
			record('schedule.run', app.slug, s.name);
			return ok(scheduleView(s).last_run, 202);
		})
	),
	'GET /api/apps/{slug}/schedules/{id}/runs': withSchedule((s) =>
		ok(s.runs.map(({ lines: _lines, truncated: _truncated, ...run }) => run))
	),
	'GET /api/apps/{slug}/schedules/{id}/runs/{run}': withSchedule((s, _app, { params }) => {
		const run = s.runs.find((r) => String(r.id) === params.run);
		return run ? ok(run) : notFound();
	})
};
