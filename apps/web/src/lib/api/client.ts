// Placeholder until the OpenAPI client is generated from kh-api (MVP phase).
// This is the only module allowed to call fetch() directly.

export interface Health {
	status: string;
	version: string;
}

export async function getHealth(): Promise<Health> {
	const res = await fetch('/api/healthz', { credentials: 'same-origin' });
	if (!res.ok) throw new Error(`healthz failed: ${res.status}`);
	return (await res.json()) as Health;
}
