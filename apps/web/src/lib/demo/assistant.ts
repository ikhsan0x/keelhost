// Demo answers for the assistant. Its checks look at the demo's own state;
// the AI part answers with a canned text and says so.
import type { Schemas } from '#lib/panel.svelte.ts';
import { hex, HOUR, now } from '#lib/demo/data.ts';
import {
	broken, done, enqueue, fail, findApp, live, notFound, ok, record, state, stepUp, type Handler
} from '#lib/demo/state.ts';

type Run = Schemas['AssistantRunView'];
type Plan = Schemas['PlanView'];
const CHECK_SECS = 1;
const ASK_SECS = 4;

const assistant: Schemas['AssistantView'] = {
	enabled: true,
	provider: { base_url: 'https://api.example.com/v1', model: 'demo-model', share_logs: false, daily_tokens: 200000 },
	tokens_today: 18240
};
let runs: Run[] = [];
/** Which job each running plan waits for. */
const jobOf = new Map<number, number>();

function plan(app: string): Plan {
	const id = Math.max(0, ...runs.flatMap((r) => r.plans.map((p) => p.id))) + 1;
	return {
		id,
		origin: 'runbook',
		finding: 0,
		summary: `${app} answers with errors`,
		steps: [`Deploy ${app} again. Its source is fetched again, so a newer version can go live.`],
		risk: 'medium',
		plan_hash: hex(id + 4000, 64),
		state: 'proposed',
		steps_done: 0,
		approved_by: null,
		error: null
	};
}

function findings(only: string | null): Pick<Run, 'findings' | 'plans'> {
	const found: Run['findings'] = [];
	const plans: Plan[] = [];
	const down = findApp(broken.app ?? '');
	if (down && !down.stopped && live(down) && (!only || only === down.slug)) {
		found.push({
			runbook: 'app_errors',
			severity: 'critical',
			app: down.slug,
			title: `${down.slug} answers with errors`,
			detail: 'The app runs but answers HTTP 502. Visitors see an error page, or 502 from the proxy.',
			advice: ['The app could not reach a service it depends on, such as a database or an API.']
		});
		plans.push(plan(down.slug));
	}
	for (const app of state.apps) {
		const v = app.volume;
		const pct = v?.used_bytes ? (v.used_bytes / (v.size_mib * 1024 * 1024)) * 100 : 0;
		if (pct < 90 || (only && only !== app.slug)) continue;
		found.push({
			runbook: 'volume_full',
			severity: 'warning',
			app: app.slug,
			title: `The volume of ${app.slug} is ${pct.toFixed(0)}% full`,
			detail: 'Writes fail when it is full, and the app may stop working.',
			advice: ["Delete what is not needed under Files, or make the volume larger on the app's Storage tab."]
		});
	}
	return { findings: found, plans };
}

function finish(run: Run, t: number): void {
	Object.assign(run, findings(run.app ?? null), { state: 'done', finished_at: t });
	if (!run.question) return;
	run.model = assistant.provider?.model ?? null;
	run.answer =
		'This is the demo, so no AI was asked. On your own server the answer to your question stands here, written by the model you chose.';
	assistant.tokens_today += 3150;
}

/** Moves runs and plans forward by the clock. */
function advance(): void {
	const t = now();
	for (const run of runs) {
		if (run.state === 'running' && t - run.created_at >= (run.question ? ASK_SECS : CHECK_SECS)) finish(run, t);
		for (const p of run.plans) {
			if (p.state === 'proposed' && t - run.created_at > HOUR) p.state = 'expired';
			const job = state.jobs.find((j) => j.id === jobOf.get(p.id));
			if (p.state !== 'running' || !job) continue;
			if (job.state === 'succeeded') Object.assign(p, { state: 'succeeded', steps_done: 1 });
			if (job.state === 'failed') Object.assign(p, { state: 'failed', error: job.last_error });
		}
	}
}

const withPlan = (handler: (p: Plan, run: Run, body: unknown) => Response): Handler => ({ params, body }) => {
	advance();
	for (const run of runs) {
		const p = run.plans.find((x) => String(x.id) === params.id);
		if (p) return p.state === 'proposed' ? handler(p, run, body) : fail(409, 'conflict', 'this plan is no longer waiting for an answer');
	}
	return notFound();
};

export const assistantRoutes: Record<string, Handler> = {
	'GET /api/assistant': () => ok(assistant),
	'PUT /api/assistant/enabled': (c) => {
		const { enabled } = c.body as Schemas['EnabledBody'];
		const set: Handler = () => {
			assistant.enabled = enabled;
			record(enabled ? 'assistant.on' : 'assistant.off', '');
			return ok(assistant);
		};
		return (enabled ? stepUp(set) : set)(c);
	},
	'PUT /api/assistant/provider': stepUp(({ body }) => {
		const { api_key: _key, ...rest } = body as Schemas['ProviderBody'];
		assistant.provider = rest;
		record('assistant.provider.set', rest.base_url, rest.model);
		return ok(assistant);
	}),
	'DELETE /api/assistant/provider': stepUp(() => {
		assistant.provider = null;
		record('assistant.provider.delete', '');
		return done();
	}),
	'POST /api/assistant/provider/test': () => ok({ uses_tools: true } satisfies Schemas['ProviderTest']),

	'GET /api/assistant/runs': () => {
		advance();
		return ok(runs.slice(0, 20));
	},
	'GET /api/assistant/runs/{id}': ({ params }) => {
		advance();
		const run = runs.find((r) => String(r.id) === params.id);
		return run ? ok(run) : notFound();
	},
	'POST /api/assistant/runs': ({ body }) => {
		advance();
		const { app, question } = body as Schemas['StartRun'];
		if (runs[0]?.state === 'running') return fail(409, 'conflict', 'the assistant is still busy with the last one');
		if (app && !findApp(app)) return notFound();
		const run: Run = {
			id: (runs[0]?.id ?? 0) + 1,
			question: question?.trim() || null,
			app: app ?? null,
			state: 'running',
			findings: [],
			unexplained: [],
			answer: null,
			error: null,
			model: null,
			plans: [],
			proposed_by: null,
			created_at: now(),
			finished_at: null
		};
		runs.unshift(run);
		record(run.question ? 'assistant.ask' : 'assistant.check', app ?? 'host');
		return ok(run, 202);
	},
	'POST /api/assistant/plans/{id}/approve': stepUp(
		withPlan((p, run, body) => {
			if ((body as Schemas['ApprovePlan']).plan_hash !== p.plan_hash) {
				return fail(409, 'conflict', 'this is not the plan you were shown; reload the page');
			}
			const app = findApp(run.findings[p.finding ?? 0]?.app ?? run.app ?? '');
			if (!app) return fail(409, 'conflict', 'the app no longer exists');
			Object.assign(p, { state: 'running', approved_by: state.me?.username ?? 'admin' });
			record('plan.approve', String(p.id), p.steps.join(' '));
			const t = now();
			const id = Math.max(...state.apps.flatMap((a) => a.deployments.map((d) => d.id))) + 1;
			app.deployments.unshift({
				id, state: 'pending', created_at: t, finished_at: null, source_commit: null,
				image_digest: null, error: null, rollback_of: null, can_roll_back: false
			});
			jobOf.set(p.id, enqueue('deploy', app.slug).id);
			return ok(p, 202);
		})
	),
	'POST /api/assistant/plans/{id}/dismiss': withPlan((p) => {
		p.state = 'dismissed';
		record('plan.dismiss', String(p.id));
		return ok(p);
	})
};

// A finished check and a proposal over MCP to look at, so the page is not
// empty at first.
runs = [
	{
		id: 2,
		question: null,
		app: 'docs',
		state: 'done',
		findings: [],
		unexplained: [],
		answer: null,
		error: null,
		model: null,
		plans: [{ ...plan('docs'), origin: 'ai', finding: null, summary: 'docs is three commits behind its branch' }],
		proposed_by: 'claude',
		created_at: now() - 120,
		finished_at: now() - 120
	},
	{
		id: 1,
		question: null,
		app: null,
		state: 'running',
		findings: [],
		unexplained: [],
		answer: null,
		error: null,
		model: null,
		plans: [],
		proposed_by: null,
		created_at: now() - 240,
		finished_at: null
	}
];
advance();
