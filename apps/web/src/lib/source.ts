import type { Schemas } from '#lib/panel.svelte.ts';
import { splitCommand } from '#lib/schedule.ts';

/** A source the user can choose; a template keeps the one it came with. */
type Source = Exclude<Schemas['SourceBody'], { kind: 'template' }>;

/** Form values for an app's source; fields of the other kinds are kept. */
export type SourceForm = {
	kind: Source['kind'];
	image: string;
	url: string;
	branch: string;
	dockerfile: string;
	port: number;
	folder: string;
	/** Commands with one argument per line; empty to use what is found. */
	build: string;
	start: string;
	/** The port of an app that ignores `PORT`; empty to use what is found. */
	ownPort: number | null;
};

export function sourceForm(source?: Source, port = 8080): SourceForm {
	const form: SourceForm = {
		kind: 'git_auto', image: '', url: '', branch: 'main', dockerfile: 'Dockerfile', port,
		folder: '', build: '', start: '', ownPort: null
	};
	if (source?.kind !== 'git_auto') return { ...form, ...source, port };
	const { url, branch, folder = '', build_command = [], start_command = [], port: ownPort = null } = source;
	return { ...form, url, branch, folder, build: build_command.join('\n'), start: start_command.join('\n'), ownPort };
}

const command = (text: string) => (text.trim() ? splitCommand(text) : []);

/** The source and port as the API takes them. */
export function sourceBody(f: SourceForm): { source: Source; internal_port: number | null } {
	const { kind, image, url, branch, dockerfile, port } = f;
	switch (kind) {
		case 'git_auto': {
			const hints = { build_command: command(f.build), start_command: command(f.start), port: f.ownPort ?? null };
			return { source: { kind, url, branch, folder: f.folder, ...hints }, internal_port: null };
		}
		case 'oci_image':
			return { source: { kind, image }, internal_port: port };
		case 'git_dockerfile':
			return { source: { kind, url, branch, dockerfile }, internal_port: port };
		case 'static_site':
			return { source: { kind, url, branch }, internal_port: null };
	}
}

/** An access token for a private repository, while it is being entered. */
export type TokenForm = { username: string; token: string };

export const tokenForm = (): TokenForm => ({ username: '', token: '' });

export const tokenBody = ({ username, token }: TokenForm): Schemas['GitAccessBody'] => ({
	username: username.trim() || null,
	token
});

/** Splits a comma or space separated list of domains. */
export const splitDomains = (text: string) => text.split(/[\s,]+/).filter(Boolean);

/** Where an app comes from, in one line. */
export function sourceText(s: Schemas['SourceBody']): string {
	switch (s.kind) {
		case 'oci_image':
			return s.image;
		case 'git_dockerfile':
			return `${s.url} (${s.branch}, ${s.dockerfile ?? 'Dockerfile'})`;
		case 'static_site':
			return `${s.url} (${s.branch}, static site)`;
		case 'git_auto':
			return `${s.url} (${[s.branch, s.folder].filter(Boolean).join(', ')})`;
		case 'template':
			return 'WordPress (template)';
	}
}
