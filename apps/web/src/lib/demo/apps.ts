// Demo answers for apps, their settings, deployments and volumes.
import type { Schemas } from '#lib/panel.svelte.ts';
import { buildLog, hex, MIB, now, runtimeLog } from '#lib/demo/data.ts';
import { keepDatabaseVolume } from '#lib/demo/databases.ts';
import {
	broken, detail, done, enqueue, fail, findApp, live, notFound, ok, record, state, stepUp, view, withApp,
	type App, type Context, type Handler
} from '#lib/demo/state.ts';

/** The repository of a Git source, which the other kinds do not have. */
const repository = (source: Schemas['SourceBody']) => ('url' in source ? source.url : null);

/** Off for a new app; only a repository can be followed. */
const autoDeploy = (source: Schemas['SourceBody']): App['auto_deploy'] =>
	repository(source) ? { enabled: false, checked_at: null, error: null } : null;

/** The host of a Git source, as the panel shows it next to a token. */
const gitHost = (source: Schemas['SourceBody']) => URL.parse(repository(source) ?? '')?.host;

/** What the demo keeps of a token: that there is one, never the token. */
function gitAccess(source: Schemas['SourceBody']): App['git_access'] {
	const host = gitHost(source);
	return host ? { host, saved_at: now() } : null;
}

function refuseName(slug: string): Response | null {
	if (!/^[a-z0-9]([a-z0-9-]{0,30}[a-z0-9])?$/.test(slug)) {
		return fail(400, 'bad_request', 'name must be lowercase letters, digits and dashes');
	}
	return findApp(slug) ? fail(409, 'conflict', `an app named ${slug} already exists`) : null;
}

function createApp({ body }: Context): Response {
	const b = body as Schemas['CreateApp'];
	const refused = refuseName(b.slug);
	if (refused) return refused;
	const app: App = {
		slug: b.slug,
		source: b.source,
		internal_port: b.internal_port ?? 8080,
		domains: b.domains,
		limits: b.limits ?? { cpu_millis: 1000, memory_mib: 512, pids: 256 },
		volume: b.volume ?? null,
		stopped: false,
		auto_deploy: autoDeploy(b.source),
		git_access: b.git_access ? gitAccess(b.source) : null,
		env: [],
		deployments: []
	};
	state.apps.push(app);
	record('app.create', b.slug);
	if (app.git_access) record('app.git_access.set', b.slug, app.git_access.host);
	return ok(view(app), 201);
}

function createWordpress({ body }: Context): Response {
	const b = body as Schemas['CreateWordpress'];
	const refused = refuseName(b.slug);
	if (refused) return refused;
	const app: App = {
		slug: b.slug,
		source: { kind: 'template', template: 'wordpress' },
		internal_port: 8080,
		domains: b.domains,
		limits: b.limits ?? { cpu_millis: 1000, memory_mib: 512, pids: 256 },
		volume: { path: '/var/www/html', size_mib: b.volume_mib },
		stopped: false,
		auto_deploy: null,
		database: {
			engine: 'mariadb', size_mib: b.database_mib, memory_mib: b.database_memory_mib,
			started_at: null, down: null, dump: null, dump_error: null, used_bytes: null
		},
		git_access: null,
		env: [],
		deployments: []
	};
	state.apps.push(app);
	record('app.create', b.slug, 'WordPress');
	enqueue('apply_database', b.slug);
	deploy(app);
	return ok(view(app), 201);
}

function removeApp(app: App): Response {
	const job = enqueue('remove_app', app.slug);
	if (app.volume?.mounted) {
		state.leftovers.push({
			app: app.slug,
			database: false,
			size_bytes: app.volume.size_mib * MIB,
			used_bytes: app.volume.used_bytes ?? 0
		});
	}
	keepDatabaseVolume(app);
	state.apps = state.apps.filter((a) => a !== app);
	state.alerts = state.alerts.filter((a) => a.subject !== app.slug);
	state.schedules = state.schedules.filter((s) => s.app !== app.slug);
	return ok(job, 202);
}

const nextDeployment = () => Math.max(0, ...state.apps.flatMap((a) => a.deployments.map((d) => d.id))) + 1;

function deploy(app: App): Response {
	const id = nextDeployment();
	record('app.deploy', app.slug);
	const job = enqueue('deploy', app.slug);
	app.deployments.unshift({
		id,
		state: 'building',
		created_at: job.created_at,
		source_commit: repository(app.source) ? hex(id, 40) : null,
		can_roll_back: false
	});
	return ok(job, 202);
}

const noLive = () => fail(409, 'conflict', 'the app has no live deployment');
const control = (kind: 'stop' | 'start' | 'restart') =>
	stepUp(withApp((app) => (live(app) ? ok(enqueue(kind, app.slug), 202) : noLive())));

function logs(app: App, { query }: Context): Response {
	const current = live(app);
	if (!current) return noLive();
	const lines = Number(query.get('lines') ?? 200);
	if (!Number.isInteger(lines) || lines < 1 || lines > 500) return fail(400, 'bad_request', 'lines must be 1 to 500');
	const job = state.jobs.find((j) => j.app === app.slug && j.kind === 'stop' && j.state === 'succeeded');
	const until = app.stopped && job ? job.updated_at : now();
	const started = current.finished_at ?? current.created_at;
	return ok({
		deployment: current.id,
		lines: runtimeLog(app.slug, app.internal_port, lines, started, until, broken.app === app.slug),
		truncated: false
	} satisfies Schemas['RuntimeLogs']);
}

function rollBack(app: App, { params }: Context): Response {
	const from = app.deployments.find((d) => String(d.id) === params.id);
	if (!from) return notFound();
	if (!from.can_roll_back) return fail(409, 'conflict', `deployment ${from.id} cannot be rolled back to`);
	const job = enqueue('rollback', app.slug);
	app.deployments.unshift({
		id: nextDeployment(),
		state: 'pending',
		created_at: job.created_at,
		source_commit: from.source_commit,
		rollback_of: from.id,
		can_roll_back: false
	});
	return ok(job, 202);
}

function update(app: App, { body }: Context): Response {
	const b = body as Schemas['UpdateApp'];
	app.source = b.source;
	app.internal_port = b.source.kind === 'static_site' ? 8080 : (b.internal_port ?? app.internal_port);
	app.limits = b.limits;
	app.auto_deploy = repository(b.source) ? (app.auto_deploy ?? autoDeploy(b.source)) : null;
	// A token is for one host and does not follow the app to another.
	if (app.git_access?.host !== gitHost(b.source)) app.git_access = null;
	record('app.update', app.slug);
	return ok(view(app));
}

function putDomains(app: App, { body }: Context): Response {
	const { domains } = body as Schemas['DomainsBody'];
	if (!domains.length || domains.length > 16) return fail(400, 'bad_request', 'give 1 to 16 domains');
	const taken = domains.find((d) => state.apps.some((a) => a !== app && a.domains.includes(d)));
	if (taken) return fail(409, 'conflict', `domain ${taken} already exists`);
	app.domains = [...new Set(domains)].sort();
	record('app.domains.set', app.slug, app.domains.join(', '));
	return ok(enqueue('apply_route', app.slug), 202);
}

function putWebProtection(app: App, { body }: Context): Response {
	app.web_protection = body as Schemas['AppWebProtection'];
	record('app.web_protection', app.slug);
	return ok(enqueue('apply_route', app.slug), 202);
}

function putVolume(app: App, { body }: Context): Response {
	const b = body as Schemas['VolumeBody'];
	if (!b.path.startsWith('/')) return fail(400, 'bad_request', 'the volume path must start with /');
	app.volume = { ...app.volume, ...b };
	record('app.volume.set', app.slug, `${b.path} (${b.size_mib} MiB)`);
	return ok(view(app));
}

function volumes(): Schemas['VolumeList'] {
	const item = (app: string, database: boolean, size_mib: number, used_bytes?: number | null) => ({
		app,
		database,
		size_bytes: size_mib * MIB,
		used_bytes,
		mounted: true,
		has_app: true
	});
	const used = state.apps.flatMap(({ slug, volume, database }) => [
		...(volume?.mounted ? [item(slug, false, volume.size_mib, volume.used_bytes)] : []),
		...(database?.started_at ? [item(slug, true, database.size_mib, database.used_bytes)] : [])
	]);
	const kept = state.leftovers
		.filter((v) => v.database || !findApp(v.app))
		.map((v) => ({ ...v, mounted: true, has_app: false }));
	return { checked_at: now() - 20, volumes: [...used, ...kept] };
}

export const appRoutes: Record<string, Handler> = {
	'GET /api/apps': () => ok(state.apps.map(view)),
	'POST /api/apps': createApp,
	'POST /api/templates/wordpress': stepUp(createWordpress),
	'GET /api/apps/{slug}': withApp((app) => ok(detail(app))),
	'PUT /api/apps/{slug}': stepUp(withApp(update)),
	'PUT /api/apps/{slug}/domains': stepUp(withApp(putDomains)),
	'PUT /api/apps/{slug}/web-protection': stepUp(withApp(putWebProtection)),
	'DELETE /api/apps/{slug}': stepUp(withApp(removeApp)),
	'POST /api/apps/{slug}/deploy': stepUp(withApp(deploy)),
	'POST /api/apps/{slug}/deployments/{id}/rollback': stepUp(withApp(rollBack)),
	'GET /api/apps/{slug}/deployments/{id}/build-log': withApp((app, { params }) => {
		const d = app.deployments.find((x) => String(x.id) === params.id);
		return d ? ok({ log: buildLog(app.slug, d) } satisfies Schemas['BuildLog']) : notFound();
	}),
	'GET /api/apps/{slug}/logs': withApp(logs),
	'POST /api/apps/{slug}/stop': control('stop'),
	'POST /api/apps/{slug}/start': control('start'),
	'POST /api/apps/{slug}/restart': control('restart'),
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
	'PUT /api/apps/{slug}/git-access': stepUp(
		withApp((app, { body }) => {
			const { token } = body as Schemas['GitAccessBody'];
			const access = gitAccess(app.source);
			if (!access) {
				return fail(409, 'conflict', 'only an app from a Git repository can have an access token');
			}
			if (token.trim().length < 8) return fail(400, 'bad_request', 'that does not look like an access token');
			app.git_access = access;
			record('app.git_access.set', app.slug, access.host);
			return done();
		})
	),
	'DELETE /api/apps/{slug}/git-access': stepUp(
		withApp((app) => {
			if (!app.git_access) return notFound();
			app.git_access = null;
			record('app.git_access.delete', app.slug);
			return done();
		})
	),
	'PUT /api/apps/{slug}/volume': withApp(putVolume),
	'GET /api/volumes': () => ok(volumes())
};
