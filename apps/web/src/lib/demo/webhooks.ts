// Demo answers for the public address and the webhooks behind it.
import type { Schemas } from '#lib/panel.svelte.ts';
import { hex, now } from '#lib/demo/data.ts';
import {
	done, enqueue, fail, notFound, ok, record, state, stepUp, withApp,
	type App, type Handler
} from '#lib/demo/state.ts';

const address = (host: string, app: App) => `https://${host}/hooks/${hex(app.slug.length + app.deployments.length, 32)}`;

/** Every webhook moves with the public address, and has none without it. */
function setHost(host: string | null): Response {
	state.settings.public_api_host = host;
	for (const app of state.apps) {
		const hook = app.auto_deploy?.webhook;
		if (hook) hook.url = host && address(host, app);
	}
	return ok(enqueue('apply_public_api', null), 202);
}

export const webhookRoutes: Record<string, Handler> = {
	'PUT /api/settings/public-api': stepUp(({ body }) => {
		const host = (body as Schemas['PublicApiBody']).host.trim().toLowerCase();
		if (!/^([a-z0-9]([a-z0-9-]*[a-z0-9])?\.)+[a-z][a-z0-9-]*$/.test(host)) {
			return fail(400, 'bad_request', `invalid hostname ${JSON.stringify(host)}`);
		}
		const owner = state.apps.find((a) => a.domains.includes(host));
		if (owner) {
			return fail(409, 'conflict', `${host} belongs to the app ${owner.slug}; choose a name of its own`);
		}
		record('settings.public_api.set', '', host);
		return setHost(host);
	}),
	'DELETE /api/settings/public-api': () => {
		const host = state.settings.public_api_host;
		if (!host) return notFound();
		record('settings.public_api.delete', '', host);
		return setHost(null);
	},
	'POST /api/apps/{slug}/push-webhook': stepUp(
		withApp((app) => {
			if (!app.auto_deploy) {
				return fail(409, 'conflict', 'only an app from a Git repository can have a webhook for pushes');
			}
			const host = state.settings.public_api_host;
			if (!host) return fail(409, 'conflict', 'set the public address in Settings first');
			const url = address(host, app);
			app.auto_deploy.webhook = { url, created_at: now(), last_ok_at: null, last_refused_at: null };
			record('app.push_webhook.set', app.slug);
			const secret = `whsec_${btoa('not a secret, only the demo page')}`;
			return ok({ url, secret } satisfies Schemas['PushWebhookCreated'], 201);
		})
	),
	'DELETE /api/apps/{slug}/push-webhook': withApp((app) => {
		if (!app.auto_deploy?.webhook) return notFound();
		app.auto_deploy.webhook = null;
		record('app.push_webhook.delete', app.slug);
		return done();
	})
};
