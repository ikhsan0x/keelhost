// Promise-based replacement for the browser's confirm(); `ConfirmDialog.svelte`
// renders the open request.

export type ConfirmRequest = {
	title: string;
	body: string;
	/** Label of the button that goes ahead. */
	action: string;
	danger?: boolean;
	/** Text the user has to type before the action button is enabled. */
	typeToConfirm?: string;
};

class Confirmation {
	request = $state<ConfirmRequest | null>(null);
	#waiting: ((ok: boolean) => void) | null = null;

	ask(request: ConfirmRequest): Promise<boolean> {
		this.#waiting?.(false);
		this.request = request;
		return new Promise((resolve) => (this.#waiting = resolve));
	}

	finish(ok: boolean): void {
		const waiting = this.#waiting;
		this.#waiting = null;
		this.request = null;
		waiting?.(ok);
	}
}

export const confirmation = new Confirmation();

/** Asks in a modal; resolves true only if the user picked the action. */
export function confirmAction(request: ConfirmRequest): Promise<boolean> {
	return confirmation.ask(request);
}
