// Short messages shown at the top right; `Toaster.svelte` renders them.

export type ToastKind = 'success' | 'error' | 'info';
export type Toast = { id: number; kind: ToastKind; text: string };

/** Errors stay longer, because they usually need reading twice. */
const LIFETIME_MS: Record<ToastKind, number> = { success: 4000, info: 4000, error: 8000 };
const MAX_VISIBLE = 4;

class Toasts {
	items = $state<Toast[]>([]);
	/** Changes when a modal opens, which would otherwise cover the toasts. */
	modalsOpened = $state(0);
	#timers = new Map<number, ReturnType<typeof setTimeout>>();
	#nextId = 1;

	show(kind: ToastKind, text: string): void {
		// The same message again replaces the old one instead of stacking up.
		for (const t of this.items) if (t.kind === kind && t.text === text) this.dismiss(t.id);
		const toast = { id: this.#nextId++, kind, text };
		this.items.push(toast);
		while (this.items.length > MAX_VISIBLE) this.dismiss(this.items[0]!.id);
		this.release(toast);
	}

	success(text: string): void {
		this.show('success', text);
	}

	error(text: string): void {
		this.show('error', text);
	}

	info(text: string): void {
		this.show('info', text);
	}

	dismiss(id: number): void {
		this.hold(id);
		this.items = this.items.filter((t) => t.id !== id);
	}

	/** Stops the auto-close timer while the pointer or focus is on a toast. */
	hold(id: number): void {
		clearTimeout(this.#timers.get(id));
		this.#timers.delete(id);
	}

	/** (Re)starts the auto-close timer. */
	release(toast: Toast): void {
		this.hold(toast.id);
		this.#timers.set(
			toast.id,
			setTimeout(() => this.dismiss(toast.id), LIFETIME_MS[toast.kind])
		);
	}
}

export const toasts = new Toasts();
