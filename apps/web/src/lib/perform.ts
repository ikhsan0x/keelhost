import { guarded, isStepUp, message } from '#lib/panel.svelte.ts';
import { toasts } from '#lib/toast.svelte.ts';

type Result<T> = { data?: T; error?: unknown; response: Response };

/**
 * Runs a change through the step-up prompt and reports the outcome as a
 * toast. Success is the HTTP status, not the body: many changes answer 204.
 * Returns the result, or null if the change did not go through.
 */
export async function perform<T>(
	run: () => Promise<Result<T>>,
	done?: string | ((data: T | undefined) => string)
): Promise<Result<T> | null> {
	const result = await guarded(run);
	if (!result.response.ok) {
		if (isStepUp(result.error)) toasts.info('Cancelled. This action needs a fresh authenticator code.');
		else toasts.error(message(result.error));
		return null;
	}
	if (done) toasts.success(typeof done === 'string' ? done : done(result.data));
	return result;
}
