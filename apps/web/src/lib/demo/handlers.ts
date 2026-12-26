// In-memory stand-in for the panel API, used only by the static demo build
// (ADR-0014). `bun run check:demo` fails if an API path has no handler here.
import type { Schemas } from '#lib/panel.svelte.ts';
import { appRoutes } from '#lib/demo/apps.ts';
import { backupVolumeRoutes, restoring } from '#lib/demo/backups.ts';
import { databaseRoutes } from '#lib/demo/databases.ts';
import { fileRoutes } from '#lib/demo/files.ts';
import { scheduleRoutes } from '#lib/demo/schedules.ts';
import { hex, MIB, now } from '#lib/demo/data.ts';
import { appPoint, appSeries, hostNow, hostSeries } from '#lib/demo/metrics.ts';
import {
	advance, broken, done, fail, live, notFound, ok, record, state, stepUp, withApp,
	type App, type Context, type Handler
} from '#lib/demo/state.ts';

const STEP_UP_SECS = 300;

function health(app: App): Schemas['AppHealth'] {
	if (!live(app)) return { slug: app.slug, stopped: false };
	if (app.stopped) return { slug: app.slug, stopped: true, state: 'exited' };
	const point = appPoint(app.slug, app.limits.memory_mib);
	const isDown = broken.app === app.slug;
	return {
		slug: app.slug,
		stopped: false,
		state: 'running',
		up: !isDown,
		status: isDown ? 502 : 200,
		cpu_pct: point.cpu_pct,
		mem_bytes: point.mem_bytes,
		mem_limit_bytes: app.limits.memory_mib * MIB,
		restart_count: isDown ? 4 : 0,
		latency_ms: isDown ? null : point.latency_ms
	};
}

function signIn(username: string): Schemas['Me'] {
	state.me = { username, step_up_until: null, recovery_codes_left: 8 };
	record('auth.login', username);
	return state.me;
}

function auditPage({ query }: Context): Response {
	const limit = Number(query.get('limit') ?? 50);
	const before = Number(query.get('before') ?? Infinity);
	const prefix = query.get('action') ?? '';
	const matches = state.audit.filter((e) => e.seq < before && e.action.startsWith(prefix));
	const events = matches.slice(0, limit);
	return ok({
		events,
		next_before: matches.length > limit ? events.at(-1)!.seq : null
	} satisfies Schemas['AuditPage']);
}

function runBackup(): Response {
	if (state.backups.runs[0]?.state === 'running') return fail(409, 'conflict', 'a backup is already running');
	if (restoring()) return fail(409, 'conflict', 'a volume is being restored');
	const run_id = (state.backups.runs[0]?.id ?? 0) + 1;
	state.backups.runs.unshift({ id: run_id, trigger: 'manual', state: 'running', started_at: now(), volumes: [] });
	record('backup.run', 'backups');
	return ok({ run_id } satisfies Schemas['RunStarted'], 202);
}

/** Keys are `METHOD path`, with paths spelled as in openapi.json. */
export const routes: Record<string, Handler> = {
	'GET /api/healthz': () => ok({ status: 'ok', version: 'demo' } satisfies Schemas['Health']),

	'GET /api/setup': () => ok({ needed: false } satisfies Schemas['SetupStatus']),
	'POST /api/setup/begin': ({ body }) =>
		ok({
			secret: 'DEMO DEMO DEMO DEMO',
			otpauth_uri: `otpauth://totp/Keelhost:${encodeURIComponent((body as Schemas['SetupBegin']).username)}?secret=DEMO`
		} satisfies Schemas['TotpEnrollment']),
	'POST /api/setup/complete': ({ body }) => {
		const { username } = signIn((body as Schemas['SetupComplete']).username);
		const recovery_codes = Array.from({ length: 8 }, (_, i) => hex(i + 50, 16).replace(/(.{4})(?=.)/g, '$1-'));
		return ok({ username, recovery_codes } satisfies Schemas['SetupDone']);
	},

	'GET /api/auth/me': () => (state.me ? ok(state.me) : fail(401, 'unauthenticated', 'sign in first')),
	'POST /api/auth/login': ({ body }) => ok(signIn((body as Schemas['Login']).username)),
	'POST /api/auth/logout': () => {
		state.me = null;
		return done();
	},
	'POST /api/auth/step-up': () => {
		if (!state.me) return fail(401, 'unauthenticated', 'sign in first');
		state.me = { ...state.me, step_up_until: now() + STEP_UP_SECS };
		return ok(state.me);
	},

	'GET /api/overview': () =>
		ok({
			host: hostNow(),
			apps: state.apps.map(health),
			open_alerts: state.alerts.filter((a) => !a.resolved_at)
		} satisfies Schemas['Overview']),
	'GET /api/metrics/host': ({ query }) => ok(hostSeries(query.get('range'))),
	'GET /api/metrics/apps/{slug}': withApp((app, { query }) => {
		const first = app.deployments.findLast((d) => d.state === 'live');
		if (!first) return ok([]);
		const downSince = broken.app === app.slug ? now() - 600 : null;
		return ok(appSeries(app.slug, app.limits.memory_mib, query.get('range'), first.created_at, downSince));
	}),
	'GET /api/alerts': ({ query }) =>
		ok(state.alerts.filter((a) => query.get('open') !== 'true' || !a.resolved_at)),
	'GET /api/audit': auditPage,
	'GET /api/audit/verify': () => ok({ intact: true } satisfies Schemas['AuditVerification']),

	...appRoutes,
	...backupVolumeRoutes,
	...databaseRoutes,
	...fileRoutes,
	...scheduleRoutes,
	'GET /api/jobs': () => ok(state.jobs.slice(0, 50)),
	'GET /api/jobs/{id}': ({ params }) => {
		const job = state.jobs.find((j) => String(j.id) === params.id);
		return job ? ok(job) : notFound();
	},

	'GET /api/backups': () =>
		ok({
			...state.backups,
			running: state.backups.runs[0]?.state === 'running',
			restoring: restoring()
		} satisfies Schemas['BackupOverview']),
	'POST /api/backups/run': stepUp(runBackup),
	'PUT /api/backups/schedule': stepUp(({ body }) => {
		state.backups.schedule = body as Schemas['ScheduleBody'];
		record('backup.schedule', 'backups');
		return done();
	}),
	'GET /api/backups/snapshots': () =>
		ok(
			state.backups.runs
				.filter((r) => r.snapshot_id)
				.map((r) => ({ id: r.snapshot_id!, time: new Date(r.started_at * 1000).toISOString() }))
		),
	'PUT /api/backups/target': stepUp(({ body }) => {
		// Keep only what the panel would show again; never the secrets.
		const { endpoint, bucket, prefix, region, access_key_id } = body as Schemas['TargetBody'];
		state.backups.target = { endpoint, bucket, prefix, region, access_key_id };
		record('backup.target.set', 'backups', bucket);
		return ok({ repository: 'created' } satisfies Schemas['TargetSaved']);
	}),
	'DELETE /api/backups/target': stepUp(() => {
		state.backups.target = null;
		record('backup.target.delete', 'backups');
		return done();
	}),

	'GET /api/settings': () => ok(state.settings),
	'PUT /api/settings/addresses': stepUp(({ body }) => {
		Object.assign(state.settings, body as Schemas['ServerAddresses']);
		record('settings.addresses', 'server');
		return done();
	}),
	'PUT /api/settings/cloudflare': stepUp(() => {
		state.settings.cloudflare_configured = true;
		record('settings.cloudflare.set', 'cloudflare');
		return done();
	}),
	'DELETE /api/settings/cloudflare': stepUp(() => {
		state.settings.cloudflare_configured = false;
		record('settings.cloudflare.delete', 'cloudflare');
		return done();
	}),
	'PUT /api/settings/alerts/webhook': stepUp(() => {
		state.settings.alerts_webhook_configured = true;
		record('settings.alerts_webhook.set', 'alerts');
		return done();
	}),
	'DELETE /api/settings/alerts/webhook': stepUp(() => {
		state.settings.alerts_webhook_configured = false;
		record('settings.alerts_webhook.delete', 'alerts');
		return done();
	}),
	'POST /api/settings/alerts/webhook/test': stepUp(() => {
		record('settings.alerts_webhook.test', 'alerts');
		return done();
	})
};

const compiled = Object.entries(routes).map(([key, handler]) => {
	const [method, path] = key.split(' ') as [string, string];
	const names = [...path.matchAll(/\{(\w+)\}/g)].map((m) => m[1]!);
	return { method, names, handler, pattern: new RegExp(`^${path.replace(/\{\w+\}/g, '([^/]+)')}$`) };
});

/** Uploads arrive as bytes, everything else as JSON. */
async function readBody(request: Request): Promise<unknown> {
	const upload = request.headers.get('Content-Type') === 'application/octet-stream';
	const bytes = new Uint8Array(await request.arrayBuffer());
	if (upload || !bytes.length) return upload ? bytes : undefined;
	return JSON.parse(new TextDecoder().decode(bytes));
}

/** Answers one API request from memory. */
export async function answer(request: Request): Promise<Response> {
	const url = new URL(request.url);
	advance();
	for (const { method, names, handler, pattern } of compiled) {
		const match = method === request.method ? pattern.exec(url.pathname) : null;
		if (!match) continue;
		const params = Object.fromEntries(names.map((n, i) => [n, decodeURIComponent(match[i + 1]!)]));
		return handler({ params, query: url.searchParams, body: await readBody(request) });
	}
	return notFound();
}
