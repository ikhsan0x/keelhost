// Demo answers for signing in and account security. Every password, code and
// passkey is accepted, and none is kept.
import type { Schemas } from '#lib/panel.svelte.ts';
import { hex, now } from '#lib/demo/data.ts';
import {
	done, fail, notFound, ok, record, state, stepUp,
	type Context, type Handler
} from '#lib/demo/state.ts';

const STEP_UP_SECS = 300;
const TIMEOUT_MS = 300_000;
const signedOut = () => fail(401, 'unauthenticated', 'sign in first');

const enrollment = (username: string): Schemas['TotpEnrollment'] => ({
	secret: 'DEMODEMODEMODEMO',
	otpauth_uri: `otpauth://totp/Keelhost:${encodeURIComponent(username)}?secret=DEMODEMODEMODEMO&issuer=Keelhost`
});

const recoveryCodes = () =>
	Array.from({ length: 10 }, (_, i) => hex(i + 50, 16).replace(/(.{4})(?=.)/g, '$1-'));

const request = (): Schemas['PasskeyRequest'] => ({
	challenge: '',
	rp_id: 'localhost',
	timeout_ms: TIMEOUT_MS,
	credentials: []
});

function signIn(username: string, signed_in_with: Schemas['SignedInWith'] = 'authenticator'): Schemas['Me'] {
	state.me = {
		username,
		step_up_until: null,
		recovery_codes_left: 8,
		signed_in_with,
		passkey_works_here: state.account.passkeys.length > 0
	};
	record('auth.login', '', signed_in_with);
	return state.me;
}

function reset(username: string, action: string): Response {
	signIn(username);
	state.me!.recovery_codes_left = 10;
	record(action, username);
	return ok({ username, recovery_codes: recoveryCodes() } satisfies Schemas['SetupDone']);
}

function endSessions(keep: (s: Schemas['SessionView']) => boolean): number {
	const before = state.account.sessions.length;
	state.account.sessions = state.account.sessions.filter(keep);
	return before - state.account.sessions.length;
}

const endOthers = () => endSessions((s) => s.current);

function addPasskey({ body }: Context): Response {
	const { passkeys } = state.account;
	const added: Schemas['PasskeyView'] = {
		id: Math.max(0, ...passkeys.map((p) => p.id)) + 1,
		name: (body as Schemas['PasskeyCreated']).name.trim(),
		host: 'localhost',
		works_here: true,
		synced: false,
		created_at: now(),
		last_used_at: null
	};
	passkeys.push(added);
	state.me!.passkey_works_here = true;
	record('auth.passkey_add', added.host, added.name);
	return ok(added, 201);
}

function deletePasskey({ params }: Context): Response {
	const gone = state.account.passkeys.find((p) => String(p.id) === params.id);
	if (!gone) return notFound();
	state.account.passkeys = state.account.passkeys.filter((p) => p !== gone);
	state.me!.passkey_works_here = state.account.passkeys.length > 0;
	record('auth.passkey_delete', '', gone.name);
	return done();
}

export const accountRoutes: Record<string, Handler> = {
	'GET /api/setup': () =>
		ok({ needed: false, passkeys: state.account.passkeys.length > 0 } satisfies Schemas['SetupStatus']),
	'POST /api/setup/begin': ({ body }) => ok(enrollment((body as Schemas['SetupBegin']).username)),
	'POST /api/setup/complete': ({ body }) => reset((body as Schemas['SetupComplete']).username, 'setup.complete'),
	'POST /api/recover/begin': () =>
		ok({ username: 'admin', enrollment: enrollment('admin') } satisfies Schemas['RecoverBegun']),
	'POST /api/recover/complete': () => {
		state.account.passkeys = [];
		endOthers();
		return reset('admin', 'auth.recovery_done');
	},

	'GET /api/auth/me': () => (state.me ? ok(state.me) : signedOut()),
	'POST /api/auth/login/passkey': () => ok(request()),
	'POST /api/auth/login': ({ body }) => {
		const { username, passkey } = body as Schemas['Login'];
		return ok(signIn(username, passkey ? 'passkey' : 'authenticator'));
	},
	'POST /api/auth/logout': () => {
		state.me = null;
		return done();
	},
	'POST /api/auth/step-up/passkey': () => ok(request()),
	'POST /api/auth/step-up': () => {
		if (!state.me) return signedOut();
		state.me = { ...state.me, step_up_until: now() + STEP_UP_SECS };
		return ok(state.me);
	},

	'GET /api/account': () => {
		if (!state.me) return signedOut();
		const { username, recovery_codes_left } = state.me;
		return ok({ ...state.account, username, recovery_codes_left } satisfies Schemas['AccountView']);
	},
	'PUT /api/account/password': stepUp(() => {
		state.account.password_changed_at = now();
		endOthers();
		record('auth.password_change', '');
		return done();
	}),
	'POST /api/account/authenticator': stepUp(() => ok(enrollment(state.me!.username))),
	'PUT /api/account/authenticator': () => {
		state.account.authenticator_changed_at = now();
		endOthers();
		record('auth.authenticator_replace', '');
		return done();
	},
	'POST /api/account/recovery-codes': stepUp(() => {
		const recovery_codes = recoveryCodes();
		state.me!.recovery_codes_left = recovery_codes.length;
		record('auth.recovery_codes_replace', '');
		return ok({ recovery_codes } satisfies Schemas['RecoveryCodes']);
	}),
	'POST /api/account/passkeys/begin': stepUp(() => {
		const { username } = state.me!;
		const { challenge, rp_id, timeout_ms } = request();
		const options = { challenge, rp_id, timeout_ms, user_id: '', username, algorithms: [-7], exclude: [] };
		return ok(options satisfies Schemas['PasskeyCreation']);
	}),
	'POST /api/account/passkeys': addPasskey,
	'DELETE /api/account/passkeys/{id}': stepUp(deletePasskey),
	'DELETE /api/account/sessions/{id}': ({ params }) => {
		if (!endSessions((s) => s.id !== params.id)) return notFound();
		record('auth.session_end', params.id!);
		return done();
	},
	'DELETE /api/account/sessions': () => {
		const ended = endOthers();
		record('auth.session_end_others', '', String(ended));
		return ok({ ended } satisfies Schemas['SessionsEnded']);
	}
};
