// In-memory stand-in for the panel API, used only by the static demo build
// (ADR-0014). `bun run check:demo` fails if an API path has no handler here.
import type { Schemas } from '#lib/panel.svelte.ts';
import { buildLog, finishedDeployment, hex, initialState, MIB, now, type DemoState } from '#lib/demo/data.ts';
import { appPoint, appSeries, hostNow, hostSeries } from '#lib/demo/metrics.ts';

type Context = {
	params: Record<string, string>;
	query: URLSearchParams;
	// Bodies come from the typed client, so handlers cast them to their schema.
	body: unknown;
};
type Handler = (c: Context) => Response;

const STEP_UP_SECS = 300;
const QUEUED_SECS = 2;
const DEPLOY_SECS = 8;
const BACKUP_SECS = 5;

let state: DemoState = initialState();
/** The app that starts out broken, so the demo shows a failing check. */
let down: string | null = 'shop-api';

const ok = (body: unknown, status = 200) => Response.json(body, { status });
const done = () => new Response(null, { status: 204 });
function fail(status: number, error: string, message: string): Response {
	return Response.json({ error, message } satisfies Schemas['ErrorBody'], { status });
}
const notFound = () => fail(404, 'not_found', 'not found');

function record(action: string, target: string, detail = '', actor = state.me?.username ?? 'admin'): void {
	state.audit.unshift({ seq: state.audit[0]!.seq + 1, at: now(), actor, action, target, detail });
}

const findApp = (slug?: string) => state.apps.find((a) => a.slug === slug);
type App = NonNullable<ReturnType<typeof findApp>>;

function enqueue(kind: string, app: string): Schemas['JobView'] {
	const at = now();
	const id = state.jobs[0]!.id + 1;
	const job = { id, kind, app, state: 'queued', attempts: 0, last_error: null, created_at: at, updated_at: at };
	state.jobs.unshift(job);
	record('job.enqueue', app, JSON.stringify({ kind, app }));
	return job;
}

/** Moves background work forward by the clock; runs before every answer. */
function advance(): void {
	const t = now();
	for (const job of state.jobs) {
		const age = t - job.created_at;
		const deployment = findApp(job.app ?? '')?.deployments[0];
		if (job.state === 'queued' && age >= QUEUED_SECS) {
			Object.assign(job, { state: 'running', attempts: 1, updated_at: t });
			if (job.kind === 'deploy' && deployment) deployment.state = 'starting';
		}
		if (job.state === 'running' && age >= DEPLOY_SECS) {
			Object.assign(job, { state: 'succeeded', updated_at: t });
			if (job.kind === 'deploy') finishDeploy(job.app!, t);
		}
	}
	const run = state.backups.runs[0];
	if (run?.state === 'running' && t - run.started_at >= BACKUP_SECS) {
		Object.assign(run, {
			state: 'succeeded',
			finished_at: t,
			snapshot_id: hex(run.id + 900, 64),
			bytes_added: 1.2 * MIB,
			files: 214
		});
		state.backups.last_success_at = t;
		record('backup.succeeded', 'backups', run.snapshot_id!.slice(0, 8), 'system');
	}
}

function finishDeploy(slug: string, t: number): void {
	const app = findApp(slug);
	const d = app?.deployments[0];
	if (!app || !d) return;
	Object.assign(d, finishedDeployment(d.id, d.created_at, t - d.created_at, d.source_commit != null));
	if (app.volume) app.volume = { ...app.volume, mounted: true, used_bytes: app.volume.used_bytes ?? 4 * MIB };
	if (down !== slug) return;
	down = null;
	for (const alert of state.alerts) {
		if (alert.subject === slug && !alert.resolved_at) alert.resolved_at = t;
	}
	record('alert.resolve', slug, 'app_down', 'system');
}

const live = (app: App) => app.deployments.find((d) => d.state === 'live') ?? null;

function view(app: App): Schemas['AppView'] {
	const { deployments: _deployments, env: _env, ...rest } = app;
	return { ...rest, live: live(app) };
}

function detail(app: App): Schemas['AppDetail'] {
	return { ...app, live: live(app), jobs: state.jobs.filter((j) => j.app === app.slug).slice(0, 10) };
}

function health(app: App): Schemas['AppHealth'] {
	if (!live(app)) return { slug: app.slug };
	const point = appPoint(app.slug, app.limits.memory_mib);
	const isDown = down === app.slug;
	return {
		slug: app.slug,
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

/** Wraps a change that the panel allows only after a fresh second factor. */
function stepUp(handler: Handler): Handler {
	return (c) =>
		(state.me?.step_up_until ?? 0) > now()
			? handler(c)
			: fail(403, 'step_up_required', 'confirm with your authenticator code first');
}

function withApp(handler: (app: App, c: Context) => Response): Handler {
	return (c) => {
		const app = findApp(c.params.slug);
		return app ? handler(app, c) : notFound();
	};
}

function signIn(username: string): Schemas['Me'] {
	state.me = { username, step_up_until: null, recovery_codes_left: 8 };
	record('auth.login', username);
	return state.me;
}

function createApp({ body }: Context): Response {
	const b = body as Schemas['CreateApp'];
	if (!/^[a-z0-9]([a-z0-9-]{0,30}[a-z0-9])?$/.test(b.slug)) {
		return fail(400, 'bad_request', 'name must be lowercase letters, digits and dashes');
	}
	if (findApp(b.slug)) return fail(409, 'conflict', `an app named ${b.slug} already exists`);
	const app: App = {
		slug: b.slug,
		source: b.source,
		internal_port: b.internal_port ?? 8080,
		domains: b.domains,
		limits: b.limits ?? { cpu_millis: 1000, memory_mib: 512, pids: 256 },
		volume: b.volume ?? null,
		env: [],
		deployments: []
	};
	state.apps.push(app);
	record('app.create', b.slug);
	return ok(view(app), 201);
}

function removeApp(app: App): Response {
	const job = enqueue('remove_app', app.slug);
	if (app.volume?.mounted) {
		state.leftovers.push({
			app: app.slug,
			size_bytes: app.volume.size_mib * MIB,
			used_bytes: app.volume.used_bytes ?? 0
		});
	}
	state.apps = state.apps.filter((a) => a !== app);
	state.alerts = state.alerts.filter((a) => a.subject !== app.slug);
	return ok(job, 202);
}

function deploy(app: App): Response {
	const id = Math.max(0, ...state.apps.flatMap((a) => a.deployments.map((d) => d.id))) + 1;
	record('app.deploy', app.slug);
	const job = enqueue('deploy', app.slug);
	app.deployments.unshift({
		id,
		state: 'building',
		created_at: job.created_at,
		source_commit: app.source.kind === 'oci_image' ? null : hex(id, 40)
	});
	return ok(job, 202);
}

function putVolume(app: App, { body }: Context): Response {
	const b = body as Schemas['VolumeBody'];
	if (!b.path.startsWith('/')) return fail(400, 'bad_request', 'the volume path must start with /');
	app.volume = { ...app.volume, ...b };
	record('app.volume.set', app.slug, `${b.path} (${b.size_mib} MiB)`);
	return ok(view(app));
}

function volumes(): Schemas['VolumeList'] {
	const used = state.apps.flatMap((a) =>
		a.volume?.mounted
			? [
					{
						app: a.slug,
						size_bytes: a.volume.size_mib * MIB,
						used_bytes: a.volume.used_bytes,
						mounted: true,
						has_app: true
					}
				]
			: []
	);
	const kept = state.leftovers.map((v) => ({ ...v, mounted: true, has_app: !!findApp(v.app) }));
	return { checked_at: now() - 20, volumes: [...used, ...kept.filter((v) => !v.has_app)] };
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
	const run_id = (state.backups.runs[0]?.id ?? 0) + 1;
	state.backups.runs.unshift({ id: run_id, trigger: 'manual', state: 'running', started_at: now() });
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
		const downSince = down === app.slug ? now() - 600 : null;
		return ok(appSeries(app.slug, app.limits.memory_mib, query.get('range'), first.created_at, downSince));
	}),
	'GET /api/alerts': ({ query }) =>
		ok(state.alerts.filter((a) => query.get('open') !== 'true' || !a.resolved_at)),
	'GET /api/audit': auditPage,
	'GET /api/audit/verify': () => ok({ intact: true } satisfies Schemas['AuditVerification']),

	'GET /api/apps': () => ok(state.apps.map(view)),
	'POST /api/apps': createApp,
	'GET /api/apps/{slug}': withApp((app) => ok(detail(app))),
	'DELETE /api/apps/{slug}': stepUp(withApp(removeApp)),
	'POST /api/apps/{slug}/deploy': stepUp(withApp(deploy)),
	'GET /api/apps/{slug}/deployments/{id}/build-log': withApp((app, { params }) => {
		const d = app.deployments.find((x) => String(x.id) === params.id);
		return d ? ok({ log: buildLog(app.slug, d) } satisfies Schemas['BuildLog']) : notFound();
	}),
	'PUT /api/apps/{slug}/env/{name}': stepUp(
		withApp((app, { params }) => {
			const name = params.name!;
			if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name)) {
				return fail(400, 'bad_request', 'variable names use letters, digits and underscores');
			}
			if (!app.env.includes(name)) app.env = [...app.env, name].sort();
			record('app.env.set', app.slug, name);
			return done();
		})
	),
	'DELETE /api/apps/{slug}/env/{name}': stepUp(
		withApp((app, { params }) => {
			if (!app.env.includes(params.name!)) return notFound();
			app.env = app.env.filter((n) => n !== params.name);
			record('app.env.delete', app.slug, params.name);
			return done();
		})
	),
	'PUT /api/apps/{slug}/volume': withApp(putVolume),
	'GET /api/volumes': () => ok(volumes()),
	'GET /api/jobs': () => ok(state.jobs.slice(0, 50)),
	'GET /api/jobs/{id}': ({ params }) => {
		const job = state.jobs.find((j) => String(j.id) === params.id);
		return job ? ok(job) : notFound();
	},

	'GET /api/backups': () =>
		ok({
			...state.backups,
			running: state.backups.runs[0]?.state === 'running'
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

/** Answers one API request from memory. */
export async function answer(request: Request): Promise<Response> {
	const url = new URL(request.url);
	advance();
	for (const { method, names, handler, pattern } of compiled) {
		const match = method === request.method ? pattern.exec(url.pathname) : null;
		if (!match) continue;
		const params = Object.fromEntries(names.map((n, i) => [n, decodeURIComponent(match[i + 1]!)]));
		const text = await request.text();
		return handler({ params, query: url.searchParams, body: text ? JSON.parse(text) : undefined });
	}
	return notFound();
}
