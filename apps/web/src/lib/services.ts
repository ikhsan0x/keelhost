// What the panel says about the database engines and Redis of an app.
import type { Schemas } from '#lib/panel.svelte.ts';

export type Engine = Schemas['Engine'];

type EngineInfo = {
	name: string;
	/** With the version that runs. */
	title: string;
	port: number;
	/** What the app gets on a deploy. */
	variables: string[];
	/** File name ending of a dump. */
	extension: string;
	/** What reads a dump. */
	reader: string;
};

export const ENGINES: Record<Engine, EngineInfo> = {
	postgres: {
		name: 'PostgreSQL',
		title: 'PostgreSQL 18',
		port: 5432,
		variables: ['DATABASE_URL', 'DB_URL', 'PGHOST', 'PGPORT', 'PGUSER', 'PGPASSWORD', 'PGDATABASE'],
		extension: 'dump',
		reader: 'pg_restore'
	},
	mariadb: {
		name: 'MariaDB',
		title: 'MariaDB 12.3',
		port: 3306,
		variables: [
			'DATABASE_URL', 'DB_URL', 'MYSQL_HOST', 'MYSQL_PORT', 'MYSQL_USER', 'MYSQL_PASSWORD', 'MYSQL_DATABASE',
			'WORDPRESS_DB_HOST', 'WORDPRESS_DB_USER', 'WORDPRESS_DB_PASSWORD', 'WORDPRESS_DB_NAME'
		],
		extension: 'sql',
		reader: 'mariadb'
	}
};

export const REDIS_VARIABLES = ['REDIS_URL', 'REDIS_HOST', 'REDIS_PORT', 'REDIS_PASSWORD'];

type Jobs = Schemas['JobView'][];
const open = (state: string) => state === 'queued' || state === 'running';

/** The job of one service that waits or runs, and why the last one failed. */
export function serviceJobs(jobs: Jobs, service: 'database' | 'cache') {
	const own = jobs.filter((j) => j.kind.endsWith(`_${service}`));
	const last = own.find((j) => j.state !== 'cancelled');
	return {
		job: own.find((j) => open(j.state)),
		error: last?.state === 'failed' ? last.last_error : null
	};
}

export function serviceStatus(
	service: { down?: string | null; started_at?: number | null } | null | undefined,
	working: boolean
): { label: string; ok: boolean | null } {
	if (working) return { label: 'Working', ok: null };
	if (service?.down) return { label: 'Not answering', ok: false };
	return service?.started_at ? { label: 'Running', ok: true } : { label: 'Not started', ok: false };
}
