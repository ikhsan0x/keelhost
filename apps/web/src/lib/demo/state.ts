// State of the static demo (ADR-0014) and what its handlers share.
import type { Schemas } from '#lib/panel.svelte.ts';
import { finishServiceJob } from '#lib/demo/databases.ts';
import { finishDiskJob } from '#lib/demo/disk.ts';
import {
	finishedDeployment, hex, initialState, MIB, nextRun, now, replaced, taskRun, volumeRuns,
	type DemoSchedule, type DemoState
} from '#lib/demo/data.ts';

export type Context = {
	params: Record<string, string>;
	query: URLSearchParams;
	// Bodies come from the typed client, so handlers cast them to their schema.
	body: unknown;
};
export type Handler = (c: Context) => Response;

const QUEUED_SECS = 2;
const DEPLOY_SECS = 8;
const CONTROL_SECS = 4;
const BACKUP_SECS = 5;
const TASK_SECS = 4;
const AUTO_CHECK_SECS = 300;

export const state: DemoState = initialState();
/** The app that starts out broken, so the demo shows a failing check. */
export const broken: { app: string | null } = { app: 'shop-api' };

export const ok = (body: unknown, status = 200) => Response.json(body, { status });
export const done = () => new Response(null, { status: 204 });
export function fail(status: number, error: string, message: string): Response {
	return Response.json({ error, message } satisfies Schemas['ErrorBody'], { status });
}
export const notFound = () => fail(404, 'not_found', 'not found');

export function record(action: string, target: string, detail = '', actor = state.me?.username ?? 'admin'): void {
	state.audit.unshift({ seq: state.audit[0]!.seq + 1, at: now(), actor, action, target, detail });
}

export const findApp = (slug?: string) => state.apps.find((a) => a.slug === slug);
export type App = NonNullable<ReturnType<typeof findApp>>;

export function enqueue(kind: string, app: string | null): Schemas['JobView'] {
	const at = now();
	const id = state.jobs[0]!.id + 1;
	const job = { id, kind, app, state: 'queued', attempts: 0, last_error: null, created_at: at, updated_at: at };
	state.jobs.unshift(job);
	record('job.enqueue', app ?? '', JSON.stringify(app ? { kind, app } : { kind }));
	return job;
}

const isControl = (job: Schemas['JobView']) => ['stop', 'start', 'restart'].includes(job.kind);
const isShort = (job: Schemas['JobView']) => /_(database|cache|volume|images|public_api)$/.test(job.kind);
const isDeploy = (job: Schemas['JobView']) => job.kind === 'deploy' || job.kind === 'rollback';

/** Moves background work forward by the clock; runs before every answer. */
export function advance(): void {
	const t = now();
	for (const job of state.jobs) {
		const age = t - job.created_at;
		const deployment = findApp(job.app ?? '')?.deployments[0];
		if (job.state === 'queued' && age >= QUEUED_SECS) {
			Object.assign(job, { state: 'running', attempts: 1, updated_at: t });
			if (isDeploy(job) && deployment) deployment.state = 'starting';
		}
		if (job.state === 'running' && age >= (isControl(job) || isShort(job) ? CONTROL_SECS : DEPLOY_SECS)) {
			Object.assign(job, { state: 'succeeded', updated_at: t });
			if (isDeploy(job)) finishDeploy(job.app!, t);
			if (isControl(job)) finishControl(job, t);
			const app = findApp(job.app ?? '');
			if (app) finishServiceJob(app, job.kind);
			finishDiskJob(job);
		}
	}
	advanceSchedules(t);
	const run = state.backups.runs[0];
	if (run?.state === 'running' && t - run.started_at >= BACKUP_SECS) {
		Object.assign(run, {
			state: 'succeeded',
			finished_at: t,
			snapshot_id: hex(run.id + 900, 64),
			bytes_added: 1.2 * MIB,
			files: 214,
			volumes: volumeRuns(run.id)
		});
		state.backups.last_success_at = t;
		record('backup.succeeded', 'backups', run.snapshot_id!.slice(0, 8), 'system');
	}
}

export function startRun(s: DemoSchedule, trigger: string, t: number): void {
	const id = Math.max(0, ...state.schedules.flatMap((x) => x.runs.map((r) => r.id))) + 1;
	s.runs.unshift({ id, trigger, state: 'running', started_at: t, lines: [], truncated: false });
}

function advanceSchedules(t: number): void {
	for (const s of state.schedules) {
		const last = s.runs[0];
		if (last?.state === 'running' && t - last.started_at >= TASK_SECS) {
			s.runs[0] = taskRun(last.id, s.command, last.trigger, last.started_at, TASK_SECS);
		}
		const app = findApp(s.app);
		if (!app || !s.next_run_at || s.next_run_at > t) continue;
		s.next_run_at = nextRun(s.cron, t);
		if (live(app) && !app.stopped && s.runs[0]?.state !== 'running') startRun(s, 'schedule', t);
	}
	for (const { auto_deploy: auto } of state.apps) {
		if (auto?.enabled && t - (auto.checked_at ?? 0) >= AUTO_CHECK_SECS) auto.checked_at = t;
	}
}

function resolveAlerts(slug: string, t: number): void {
	const open = state.alerts.filter((a) => a.subject === slug && a.kind === 'app_down' && !a.resolved_at);
	for (const alert of open) alert.resolved_at = t;
	if (open.length) record('alert.resolve', slug, 'app_down', 'system');
}

function finishControl(job: Schemas['JobView'], t: number): void {
	const app = findApp(job.app ?? '');
	if (!app) return;
	app.stopped = job.kind === 'stop';
	// Nobody checks an app that is meant to be down.
	if (app.stopped) resolveAlerts(app.slug, t);
	else if (broken.app === app.slug) {
		Object.assign(job, { state: 'failed', last_error: 'the app did not answer on its port: HTTP 502' });
	}
}

function finishDeploy(slug: string, t: number): void {
	const app = findApp(slug);
	const d = app?.deployments[0];
	if (!app || !d) return;
	const { source_commit, rollback_of } = d;
	app.deployments = app.deployments.map((x) => (x.state === 'live' ? replaced(x) : x));
	const finished = finishedDeployment(d.id, d.created_at, t - d.created_at, source_commit != null);
	// A rollback runs the image of the version it repeats.
	const image_digest = app.deployments.find((x) => x.id === rollback_of)?.image_digest;
	app.deployments[0] = {
		...finished,
		source_commit,
		rollback_of,
		image_digest: image_digest ?? finished.image_digest
	};
	if (app.volume) app.volume = { ...app.volume, mounted: true, used_bytes: app.volume.used_bytes ?? 4 * MIB };
	app.stopped = false;
	if (broken.app !== slug) return;
	broken.app = null;
	resolveAlerts(slug, t);
}

export const live = (app: App) => app.deployments.find((d) => d.state === 'live') ?? null;

export function view(app: App): Schemas['AppView'] {
	const {
		deployments: _deployments,
		env: _env,
		database: _database,
		cache: _cache,
		git_access: _access,
		web_protection: _web,
		...rest
	} = app;
	return { ...rest, live: live(app) };
}

export function detail(app: App): Schemas['AppDetail'] {
	return {
		...app,
		web_protection: app.web_protection ?? { enabled: true, allow_from: [] },
		live: live(app),
		jobs: state.jobs.filter((j) => j.app === app.slug).slice(0, 10)
	};
}

/** Wraps a change that the panel allows only after a fresh second factor. */
export function stepUp(handler: Handler): Handler {
	return (c) =>
		(state.me?.step_up_until ?? 0) > now()
			? handler(c)
			: fail(403, 'step_up_required', 'confirm it is you with a passkey or authenticator code first');
}

export function withApp(handler: (app: App, c: Context) => Response): Handler {
	return (c) => {
		const app = findApp(c.params.slug);
		return app ? handler(app, c) : notFound();
	};
}
