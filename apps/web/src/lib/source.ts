import type { Schemas } from '#lib/panel.svelte.ts';

type Source = Schemas['SourceBody'];

/** Form values for an app's source; fields of the other kinds are kept. */
export type SourceForm = {
	kind: Source['kind'];
	image: string;
	url: string;
	branch: string;
	dockerfile: string;
	port: number;
};

export function sourceForm(source?: Source, port = 8080): SourceForm {
	const empty = { kind: 'oci_image' as const, image: '', url: '', branch: 'main', dockerfile: 'Dockerfile' };
	return { ...empty, ...source, port };
}

/** The source and port as the API takes them. */
export function sourceBody(f: SourceForm): { source: Source; internal_port: number | null } {
	const { kind, image, url, branch, dockerfile, port } = f;
	switch (kind) {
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
