// Demo answers for API tokens. The tokens it makes open nothing.
import type { Schemas } from '#lib/panel.svelte.ts';
import { hex, now } from '#lib/demo/data.ts';
import { done, fail, notFound, ok, record, state, stepUp, type Context, type Handler } from '#lib/demo/state.ts';

const DAY = 86_400;

function create({ body }: Context): Response {
	const { name, rights, apps, expires_in_days } = body as Schemas['CreateToken'];
	if (state.tokens.some((t) => t.name === name.trim())) {
		return fail(409, 'conflict', `an API token named ${name.trim()} already exists`);
	}
	const seed = 700 + state.audit[0]!.seq;
	const info: Schemas['ApiTokenView'] = {
		id: hex(seed, 16),
		name: name.trim(),
		rights,
		apps: apps ?? null,
		created_at: now(),
		expires_at: now() + expires_in_days * DAY,
		expired: false,
		last_used_at: null
	};
	state.tokens.unshift(info);
	const on = apps?.join(', ') ?? 'every app';
	record('auth.token_create', `${info.name} (${info.id})`, `${rights.join(', ')} on ${on}, for ${expires_in_days} day(s)`);
	// Not the real shape on purpose: 52 characters that say what this is.
	const token = `keelhost_${'demo'.repeat(13)}`;
	return ok({ token, info } satisfies Schemas['TokenCreated'], 201);
}

function revoke({ params }: Context): Response {
	const gone = state.tokens.find((t) => t.id === params.id);
	if (!gone) return notFound();
	state.tokens = state.tokens.filter((t) => t !== gone);
	record('auth.token_revoke', `${gone.name} (${gone.id})`);
	return done();
}

export const tokenRoutes: Record<string, Handler> = {
	'GET /api/tokens': () => ok(state.tokens),
	'POST /api/tokens': stepUp(create),
	'DELETE /api/tokens': () => {
		const revoked = state.tokens.length;
		state.tokens = [];
		record('auth.token_revoke_all', '', String(revoked));
		return ok({ revoked } satisfies Schemas['TokensRevoked']);
	},
	'DELETE /api/tokens/{id}': revoke,
	'GET /api/token': () => ok(state.tokens[0] satisfies Schemas['ApiTokenView'] | undefined),
	'GET /api/openapi.json': () => ok({ openapi: '3.1.0', info: { title: 'Keelhost panel API', version: 'demo' } })
};
