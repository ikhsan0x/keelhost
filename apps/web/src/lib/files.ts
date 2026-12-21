// Paths and transfers of the file manager.
import { api, message, session } from '#lib/panel.svelte.ts';
import { perform } from '#lib/perform.ts';
import { toasts } from '#lib/toast.svelte.ts';

const MIB = 1024 * 1024;
export const MAX_TEXT = MIB;
const MAX_UPLOAD = 100 * MIB;

/** `name` inside `folder`; the empty folder is the volume itself. */
export const join = (folder: string, name: string) => (folder ? `${folder}/${name}` : name);

export const folderLink = (path: string) => '?tab=files' + (path ? '&path=' + encodeURIComponent(path) : '');

/** Each folder on the way to `path`, the outermost first. */
export function parents(path: string): { name: string; path: string }[] {
	const names = path ? path.split('/') : [];
	return names.map((name, i) => ({ name, path: names.slice(0, i + 1).join('/') }));
}

/**
 * Asks for the code before a file is sent. The panel refuses an upload
 * without one before it has read the body, which a browser can report as a
 * lost connection instead of the refusal.
 */
async function confirmed(): Promise<boolean> {
	const until = session.me?.step_up_until ?? 0;
	if (until > Date.now() / 1000 + 10) return true;
	const ok = await session.askStepUp();
	if (!ok) toasts.info('Cancelled. This action needs a fresh authenticator code.');
	return ok;
}

export async function upload(slug: string, path: string, file: File, replace: boolean): Promise<boolean> {
	if (file.size > MAX_UPLOAD) {
		toasts.error(`${file.name} is larger than 100 MiB.`);
		return false;
	}
	if (!(await confirmed())) return false;
	const stored = await perform(
		() =>
			api.PUT('/api/apps/{slug}/files/content', {
				params: { path: { slug }, query: { path, replace } },
				headers: { 'Content-Type': 'application/octet-stream' },
				// The generated type calls any binary body a string.
				body: file as unknown as string,
				bodySerializer: (body) => body as unknown as BodyInit
			}),
		`${file.name} uploaded.`
	);
	return stored !== null;
}

function saveAs(href: string, name: string): void {
	const link = document.createElement('a');
	link.href = href;
	link.download = name;
	link.click();
}

export async function download(slug: string, path: string, name: string, size: number): Promise<void> {
	if (size > MAX_UPLOAD) {
		// Too much to hold in memory: the browser saves it directly.
		const url = `/api/apps/${encodeURIComponent(slug)}/files/content?path=${encodeURIComponent(path)}`;
		return saveAs(url, name);
	}
	try {
		const { data, error, response } = await api.GET('/api/apps/{slug}/files/content', {
			params: { path: { slug }, query: { path } },
			parseAs: 'blob'
		});
		if (!response.ok) return toasts.error(message(error));
		// An empty file has no body at all.
		const url = URL.createObjectURL(data ?? new Blob());
		saveAs(url, name);
		setTimeout(() => URL.revokeObjectURL(url), 60_000);
	} catch {
		// The panel broke off, because the file changed or the app went away.
		toasts.error(`${name} could not be read completely. Try again.`);
	}
}
