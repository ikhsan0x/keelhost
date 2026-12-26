// Demo answers for the host firewall.
import type { Schemas } from '#lib/panel.svelte.ts';
import { now } from '#lib/demo/data.ts';
import { fail, ok, record, state, stepUp, type Context, type Handler } from '#lib/demo/state.ts';

const TRIAL_SECS = 120;

function view(): Response {
	const f = state.firewall;
	if (f.trial && f.trial.until <= now()) f.trial = null;
	return ok({
		revision: f.revision,
		settings: f.trial?.settings ?? f.saved,
		trial: f.trial && { trial: f.trial.id, seconds_left: f.trial.until - now() },
		loaded: true,
		ssh_ports: [22],
		web_ports: [80, 443],
		listening: [
			{ transport: 'tcp', port: 22 },
			{ transport: 'tcp', port: 80 },
			{ transport: 'tcp', port: 443 },
			{ transport: 'udp', port: 443 },
			{ transport: 'tcp', port: 3306 },
			{ transport: 'udp', port: 51820 }
		],
		ufw: false
	} satisfies Schemas['FirewallView']);
}

/** The real helper checks much more; this keeps the demo's obvious cases. */
function put({ body }: Context): Response {
	const f = state.firewall;
	const { base, settings } = body as Schemas['FirewallChange'];
	if (f.trial) return fail(409, 'conflict', 'keep or undo the change that is waiting first');
	if (base !== f.revision) {
		return fail(409, 'conflict', 'the firewall changed in the meantime; reload the page and try again');
	}
	const bad = settings.allow.find((r) => r.first <= 8470 && r.last >= 8470);
	if (bad) return fail(400, 'bad_request', 'port 8470 is the Keelhost panel and stays closed');
	f.trial = { id: now(), until: now() + TRIAL_SECS, settings };
	record('firewall.apply', 'host');
	return view();
}

function finish(keep: boolean): Handler {
	return ({ body }) => {
		const f = state.firewall;
		if (f.trial?.id !== (body as Schemas['FirewallTrialRef']).trial) {
			return fail(409, 'conflict', 'that change is no longer waiting; the earlier rules are back');
		}
		if (keep) {
			f.saved = f.trial.settings;
			f.revision += 1;
		}
		f.trial = null;
		record(keep ? 'firewall.confirm' : 'firewall.revert', 'host');
		return view();
	};
}

export const firewallRoutes: Record<string, Handler> = {
	'GET /api/firewall': view,
	'PUT /api/firewall': stepUp(put),
	'POST /api/firewall/confirm': finish(true),
	'POST /api/firewall/revert': finish(false)
};
