// Typed client for the panel API, generated types from `bun run gen:api`.
// Pages call the API only through `api` below.

import createClient from 'openapi-fetch';
import type { components, paths } from '#lib/api/schema.d.ts';

export type Schemas = components['schemas'];
export type ErrorBody = Schemas['ErrorBody'];

// The static demo (ADR-0014) answers requests in the browser. Vite replaces
// MODE at build time, so the demo code is dropped from the panel's own build.
export const api = createClient<paths>(
	import.meta.env.MODE === 'demo'
		? {
				baseUrl: '',
				fetch: async (request) => (await import('#lib/demo/handlers.ts')).answer(request)
			}
		: { baseUrl: '' }
);

/** Turns an error body (or a network failure) into one readable line. */
export function message(err: unknown): string {
	if (err && typeof err === 'object' && 'message' in err && typeof err.message === 'string') {
		return err.message;
	}
	return 'The panel did not answer. Check that it is running.';
}

export function isStepUp(err: unknown): boolean {
	return !!err && typeof err === 'object' && 'error' in err && err.error === 'step_up_required';
}

/** Shared UI state: who is signed in and whether a step-up prompt is open. */
class Session {
	me = $state<Schemas['Me'] | null>(null);
	loaded = $state(false);
	stepUpOpen = $state(false);
	#waiting: ((ok: boolean) => void) | null = null;

	async refresh(): Promise<void> {
		const { data, response } = await api.GET('/api/auth/me');
		if (response.status >= 500) throw new Error(message(null));
		this.me = data ?? null;
		this.loaded = true;
	}

	/** Opens the step-up prompt; resolves true once the code was accepted. */
	askStepUp(): Promise<boolean> {
		this.stepUpOpen = true;
		return new Promise((resolve) => (this.#waiting = resolve));
	}

	finishStepUp(ok: boolean): void {
		const waiting = this.#waiting;
		this.#waiting = null;
		this.stepUpOpen = false;
		waiting?.(ok);
	}
}

export const session = new Session();

/**
 * Runs a request; if the panel asks for a fresh second factor, prompts for
 * it once and retries. Returns the error body if it still fails.
 */
export async function guarded<R extends { error?: unknown }>(run: () => Promise<R>): Promise<R> {
	const first = await run();
	if (!isStepUp(first.error)) return first;
	if (!(await session.askStepUp())) return first;
	return run();
}

export function when(unix: number | null | undefined): string {
	return unix ? new Date(unix * 1000).toLocaleString() : '';
}

// The shell owns the refresh timer so the dashboard and app share one snapshot.
export const server = $state<{ overview?: Schemas['Overview']; failed: boolean }>({ failed: false });

api.use({
	onError() {
		return Response.json({ message: message(null) }, { status: 503 });
	},
	onResponse({ response, schemaPath }) {
		if (
			response.status === 401 &&
			!schemaPath.startsWith('/api/auth/') &&
			session.me &&
			!session.stepUpOpen
		) {
			session.me = null;
		}
	}
});
