// Starting data for the static demo. All names, addresses and ids are made up.
import type { Schemas } from '#lib/panel.svelte.ts';

export const MIB = 1024 * 1024;
export const GIB = 1024 * MIB;
export const HOUR = 3600;
export const DAY = 24 * HOUR;

export const now = () => Math.floor(Date.now() / 1000);

type App = Omit<Schemas['AppDetail'], 'live' | 'jobs' | 'web_protection'> & {
	/** Absent until it is changed. */
	web_protection?: Schemas['AppWebProtection'];
};

export type DemoSchedule = Omit<Schemas['TaskScheduleView'], 'last_run'> & {
	app: string;
	/** Newest first. */
	runs: Schemas['TaskRunOutput'][];
};

export type DemoFirewall = {
	revision: number;
	saved: Schemas['FirewallSettings'];
	trial: { id: number; until: number; settings: Schemas['FirewallSettings'] } | null;
	sshGuard: boolean;
	sshBlocked: { address: string; until: number }[];
};

export const initialFirewall = (): DemoFirewall => ({
	revision: 3,
	saved: {
		enabled: true,
		allow: [{ transport: 'udp', first: 51820, last: 51820, from: [], note: 'WireGuard' }],
		block: [{ address: '198.51.100.0/24', note: 'login attempts on the shop' }]
	},
	trial: null,
	sshGuard: true,
	sshBlocked: [
		{ address: '203.0.113.88', until: now() + 80_000 },
		{ address: '2001:db8:51:7::/64', until: now() + 2_100 }
	]
});

/** What the demo server keeps in memory; a page reload starts over. */
export type DemoState = {
	me: Schemas['Me'] | null;
	account: Omit<Schemas['AccountView'], 'username' | 'recovery_codes_left'>;
	tokens: Schemas['ApiTokenView'][];
	apps: App[];
	jobs: Schemas['JobView'][];
	alerts: Schemas['AlertView'][];
	audit: Schemas['AuditEventView'][];
	settings: Schemas['Settings'];
	backups: Omit<Schemas['BackupOverview'], 'running' | 'restoring'>;
	schedules: DemoSchedule[];
	firewall: DemoFirewall;
	/** Volumes that no app or database has any more. */
	leftovers: { app: string; database: boolean; size_bytes: number; used_bytes: number }[];
	/** `unused`: images no app ever needs again; `gone`: digests a cleanup removed. */
	images: { keep_versions: number; unused: number; gone: string[] };
};

/** Stable pseudo-random hex, so ids look real but never change. */
export function hex(seed: number, length: number): string {
	let x = (seed * 2654435761) >>> 0 || 1;
	let out = '';
	while (out.length < length) {
		x ^= x << 13;
		x ^= x >>> 17;
		x ^= x << 5;
		out += (x >>> 0).toString(16).padStart(8, '0');
	}
	return out.slice(0, length);
}

export function finishedDeployment(
	id: number,
	createdAt: number,
	seconds: number,
	git: boolean,
	error?: string
): Schemas['DeploymentView'] {
	return {
		id,
		state: error ? 'failed' : 'live',
		created_at: createdAt,
		finished_at: createdAt + seconds,
		source_commit: git ? hex(id, 40) : null,
		image_digest: error ? null : `sha256:${hex(id + 1000, 64)}`,
		error: error ?? null,
		rollback_of: null,
		can_roll_back: false
	};
}

/** A version that was live until a later deployment replaced it. */
export const replaced = (d: Schemas['DeploymentView']): Schemas['DeploymentView'] => ({
	...d,
	state: 'rolled_back',
	can_roll_back: true
});

/** A small cron reader for the demo: the next time in UTC, or null if it is not valid. */
export function nextRun(cron: string, after: number): number | null {
	const LIMITS = [[0, 59], [0, 23], [1, 31], [1, 12], [0, 7]] as const;
	const fields = cron.trim().split(/\s+/);
	if (fields.length !== 5) return null;
	const sets = fields.map((field, i) => {
		const [min, max] = LIMITS[i]!;
		const values = new Set<number>();
		for (const part of field.split(',')) {
			const m = /^(?:(\*)|(\d+)(?:-(\d+))?)(?:\/(\d+))?$/.exec(part);
			if (!m) return null;
			const from = m[1] ? min : Number(m[2]);
			const to = m[1] ? max : Number(m[3] ?? m[2]);
			const step = Number(m[4] ?? 1);
			if (from < min || to > max || from > to || step < 1) return null;
			for (let v = from; v <= to; v += step) values.add(v);
		}
		return values;
	});
	if (sets.some((s) => !s)) return null;
	const [minute, hour, day, month, weekday] = sets as Set<number>[];
	if (weekday!.has(7)) weekday!.add(0);
	const bothDays = !fields[2]!.startsWith('*') && !fields[4]!.startsWith('*');
	const end = after + 366 * DAY;
	for (let t = (Math.floor(after / 60) + 1) * 60; t < end; t += 60) {
		const d = new Date(t * 1000);
		if (!minute!.has(d.getUTCMinutes()) || !hour!.has(d.getUTCHours()) || !month!.has(d.getUTCMonth() + 1)) continue;
		const inMonth = day!.has(d.getUTCDate());
		const inWeek = weekday!.has(d.getUTCDay());
		if (bothDays ? inMonth || inWeek : inMonth && inWeek) return t;
	}
	return null;
}

/** A finished run and what it printed. */
export function taskRun(
	id: number,
	command: string[],
	trigger: string,
	started_at: number,
	seconds: number,
	error?: string
): Schemas['TaskRunOutput'] {
	const line = (after: number, text: string, stderr = false) => ({
		at: new Date((started_at + after) * 1000).toISOString(),
		stderr,
		text
	});
	return {
		id,
		trigger,
		state: error ? 'failed' : 'succeeded',
		started_at,
		finished_at: started_at + seconds,
		exit_code: error ? 1 : 0,
		error: error ?? null,
		lines: [
			line(0, `Starting ${command.at(-1)}`),
			line(1, 'Connected to [DATABASE_URL]'),
			error ? line(seconds, 'Error: the mail server refused the connection', true) : line(seconds, 'Finished without errors')
		],
		truncated: false
	};
}

function schedules(t: number): DemoSchedule[] {
	const cleanup = ['node', 'scripts/cleanup.js', '--older-than=30d'];
	const digest = ['node', 'scripts/send-digest.js'];
	const daily = nextRun('0 3 * * *', t)!;
	return [
		{
			id: 1,
			app: 'blog',
			name: 'Clean up old sessions',
			cron: '0 3 * * *',
			command: cleanup,
			timeout_secs: 300,
			enabled: true,
			next_run_at: daily,
			runs: [1, 2, 3, 4].map((n) => taskRun(13 - n, cleanup, 'schedule', daily - n * DAY, 3 + n))
		},
		{
			id: 2,
			app: 'blog',
			name: 'Weekly digest',
			cron: '30 6 * * 1-5',
			command: digest,
			timeout_secs: 900,
			enabled: false,
			next_run_at: null,
			runs: [taskRun(8, digest, 'manual', t - 5 * DAY, 11, 'ended with exit code 1')]
		}
	];
}

function apps(t: number): App[] {
	return [
		{
			slug: 'blog',
			source: { kind: 'git_auto', url: 'https://github.com/acme/blog.git', branch: 'main' },
			internal_port: 3000,
			domains: ['blog.example.com', 'www.blog.example.com'],
			limits: { cpu_millis: 1000, memory_mib: 1024, pids: 256 },
			volume: { path: '/data', size_mib: 5120, used_bytes: 1.9 * GIB, mounted: true },
			stopped: false,
			auto_deploy: {
				enabled: true,
				checked_at: t - 130,
				error: null,
				webhook: {
					url: `https://hooks.example.com/hooks/${hex(48, 32)}`,
					created_at: t - 4 * DAY,
					last_ok_at: t - 2 * HOUR,
					last_refused_at: null
				}
			},
			database: {
				engine: 'postgres',
				size_mib: 2048,
				memory_mib: 256,
				started_at: t - 4 * DAY,
				down: null,
				used_bytes: 312 * MIB,
				dump: { at: t - 7 * HOUR, bytes: 34 * MIB },
				dump_error: null
			},
			cache: { memory_mib: 64, started_at: t - 4 * DAY, down: null },
			env: ['SESSION_SECRET', 'SMTP_HOST'],
			deployments: [
				finishedDeployment(48, t - 2 * HOUR, 74, true),
				finishedDeployment(46, t - 26 * HOUR, 31, true, 'build failed: npm run build exited with status 1'),
				replaced(finishedDeployment(41, t - 4 * DAY, 81, true))
			]
		},
		{
			slug: 'docs',
			source: { kind: 'static_site', url: 'https://github.com/acme/docs.git', branch: 'main' },
			internal_port: 8080,
			domains: ['docs.example.com'],
			limits: { cpu_millis: 500, memory_mib: 256, pids: 128 },
			volume: null,
			stopped: false,
			auto_deploy: { enabled: false, checked_at: null, error: null },
			env: [],
			deployments: [finishedDeployment(47, t - 9 * HOUR, 12, true), replaced(finishedDeployment(39, t - 6 * DAY, 14, true))]
		},
		{
			slug: 'status',
			source: { kind: 'oci_image', image: 'ghcr.io/acme/status:2.4.1' },
			internal_port: 8080,
			domains: ['status.example.com'],
			limits: { cpu_millis: 500, memory_mib: 512, pids: 256 },
			volume: { path: '/app/data', size_mib: 1024, used_bytes: 946 * MIB, mounted: true },
			stopped: false,
			env: ['TZ'],
			deployments: [finishedDeployment(44, t - 3 * DAY, 9, false)]
		},
		{
			slug: 'shop-api',
			source: { kind: 'oci_image', image: 'ghcr.io/acme/shop-api:0.9.0' },
			internal_port: 4000,
			domains: ['api.shop.example.com'],
			limits: { cpu_millis: 1000, memory_mib: 512, pids: 256 },
			volume: null,
			stopped: false,
			env: ['STRIPE_KEY', 'DATABASE_URL'],
			deployments: [finishedDeployment(45, t - 2 * DAY, 18, false)]
		}
	];
}

function audit(t: number): Schemas['AuditEventView'][] {
	const recent: [number, string, string, string, string][] = [
		[600, 'system', 'alert.open', 'shop-api', 'app_down: no answer on port 4000'],
		[1500, 'admin', 'auth.login', 'admin', ''],
		[2 * HOUR, `token:github-actions (${hex(82, 16)})`, 'job.enqueue', 'blog', '{"kind":"deploy","app":"blog"}'],
		[2 * HOUR, 'admin', 'app.deploy', 'blog', ''],
		[3 * HOUR, 'admin', 'app.env.set', 'blog', 'SMTP_HOST'],
		[7 * HOUR, 'system', 'backup.succeeded', 'backups', hex(901, 8)],
		[9 * HOUR, 'admin', 'app.deploy', 'docs', ''],
		[26 * HOUR, 'admin', 'app.deploy', 'blog', ''],
		[30 * HOUR, 'system', 'alert.resolve', 'host', 'memory_high'],
		[2 * DAY, 'admin', 'app.create', 'shop-api', ''],
		[3 * DAY, 'admin', 'app.volume.set', 'status', '/app/data (1024 MiB)'],
		[5 * DAY, 'admin', 'backup.schedule', 'backups', 'daily, keep 7/4/6'],
		[5 * DAY, 'admin', 'backup.target.set', 'backups', 'acme-backups'],
		[6 * DAY, 'admin', 'settings.cloudflare.set', 'cloudflare', '']
	];
	const events = recent.map(([ago, actor, action, target, detail]) => ({ at: t - ago, actor, action, target, detail }));
	// Enough daily entries for a second page.
	for (let day = 7; day < 62; day++) {
		events.push({ at: t - day * DAY, actor: 'admin', action: 'auth.login', target: 'admin', detail: '' });
	}
	events.push({ at: t - 62 * DAY, actor: 'admin', action: 'setup.complete', target: 'admin', detail: '' });
	return events.map((e, i) => ({ seq: events.length - i, ...e }));
}

/** The files of the apps that have a volume. Once, one of them failed. */
export function volumeRuns(run: number, failed = false): Schemas['VolumeRunView'][] {
	return [
		{
			app: 'blog',
			snapshot_id: hex(run * 2 + 300, 64),
			files: 1840 + run * 3,
			bytes: Math.round((1.7 + run * 0.005) * GIB),
			bytes_added: Math.round(6.2 * MIB),
			consistent: true,
			note: null
		},
		{
			app: 'status',
			snapshot_id: failed ? null : hex(run * 2 + 301, 64),
			files: failed ? 0 : 37,
			bytes: failed ? 0 : 930 * MIB,
			bytes_added: failed ? 0 : Math.round(2.8 * MIB),
			consistent: !failed,
			note: failed ? 'its volume is not mounted' : null
		}
	];
}

function account(t: number): DemoState['account'] {
	const passkey = { host: 'localhost', works_here: true, synced: false };
	const session = (id: number, browser: string, age: number): Schemas['SessionView'] => ({
		id: hex(id, 16),
		browser,
		signed_in_with: id === 71 ? 'authenticator' : 'passkey',
		created_at: t - age,
		last_seen: t - age / 10,
		current: id === 71
	});
	return {
		password_changed_at: t - 62 * DAY,
		authenticator_changed_at: t - 62 * DAY,
		passkeys: [
			{ ...passkey, id: 1, name: 'Work laptop', created_at: t - 20 * DAY, last_used_at: t - 5 * HOUR },
			{ ...passkey, id: 2, name: 'Security key', created_at: t - 19 * DAY, last_used_at: null }
		],
		sessions: [session(71, 'Firefox on Linux', 1500), session(72, 'Chrome on Android', 5 * HOUR)]
	};
}

function tokens(t: number): Schemas['ApiTokenView'][] {
	const token = (seed: number, name: string, age: number, days: number) => ({
		id: hex(seed, 16),
		name,
		created_at: t - age * DAY,
		expires_at: t + (days - age) * DAY,
		expired: days <= age
	});
	return [
		{ ...token(83, 'claude', 3, 90), rights: ['read', 'logs'], apps: null, last_used_at: t - 600 },
		{ ...token(82, 'github-actions', 12, 90), rights: ['deploy'], apps: ['blog'], last_used_at: t - 2 * HOUR },
		{ ...token(81, 'uptime dashboard', 21, 30), rights: ['read', 'logs'], apps: null, last_used_at: t - 60 }
	];
}

function backups(t: number): DemoState['backups'] {
	const runs = [7, 31, 55, 79, 103].map((hours, i) => {
		const started_at = t - hours * HOUR;
		const failed = i === 3;
		return {
			id: 30 - i,
			trigger: i === 2 ? 'manual' : 'schedule',
			state: failed ? 'failed' : 'succeeded',
			started_at,
			finished_at: started_at + 14,
			snapshot_id: failed ? null : hex(901 + i, 64),
			bytes_added: failed ? null : (1.4 + i * 0.3) * MIB,
			files: failed ? null : 212 + i,
			error: failed ? 'the bucket did not answer in time' : null,
			volumes: failed ? [] : volumeRuns(30 - i, i === 4)
		};
	});
	return {
		target: {
			endpoint: 'https://s3.eu-central-1.amazonaws.com',
			bucket: 'acme-backups',
			prefix: 'vps-1',
			region: 'eu-central-1',
			access_key_id: 'EXAMPLE-KEY-ID'
		},
		schedule: { enabled: true, keep_daily: 7, keep_weekly: 4, keep_monthly: 6 },
		last_success_at: runs[0]!.started_at,
		runs
	};
}

export function initialState(): DemoState {
	const t = now();
	const job = (id: number, kind: string, app: string, ago: number, last_error: string | null = null) => ({
		id,
		kind,
		app,
		state: last_error ? 'failed' : 'succeeded',
		attempts: last_error ? 3 : 1,
		last_error,
		created_at: t - ago,
		updated_at: t - ago + 60
	});
	return {
		me: {
			username: 'admin',
			step_up_until: null,
			recovery_codes_left: 8,
			signed_in_with: 'authenticator',
			passkey_works_here: true
		},
		account: account(t),
		tokens: tokens(t),
		apps: apps(t),
		jobs: [
			job(112, 'deploy', 'blog', 2 * HOUR),
			job(111, 'deploy', 'docs', 9 * HOUR),
			job(110, 'deploy', 'blog', 26 * HOUR, 'build failed: npm run build exited with status 1'),
			job(109, 'deploy', 'shop-api', 2 * DAY),
			job(108, 'deploy', 'status', 3 * DAY),
			job(107, 'remove_app', 'old-wiki', 5 * DAY)
		],
		alerts: [
			{ id: 9, kind: 'app_down', subject: 'shop-api', message: 'No answer on port 4000 (HTTP 502).', opened_at: t - 600, resolved_at: null },
			{ id: 8, kind: 'volume_full', subject: 'status', message: 'The volume is 92% full.', opened_at: t - 5 * HOUR, resolved_at: null },
			{ id: 7, kind: 'memory_high', subject: 'host', message: 'Memory stayed above 90%.', opened_at: t - 31 * HOUR, resolved_at: t - 30 * HOUR },
			{ id: 6, kind: 'backup_failed', subject: 'backups', message: 'The bucket did not answer in time.', opened_at: t - 79 * HOUR, resolved_at: t - 55 * HOUR }
		],
		schedules: schedules(t),
		audit: audit(t),
		settings: {
			public_ipv4: '203.0.113.10',
			public_ipv6: '2001:db8::10',
			cloudflare_configured: true,
			alerts_webhook_configured: true,
			public_api_host: 'hooks.example.com'
		},
		backups: backups(t),
		firewall: initialFirewall(),
		leftovers: [{ app: 'old-wiki', database: false, size_bytes: 2 * GIB, used_bytes: 640 * MIB }],
		images: { keep_versions: 5, unused: 3, gone: [] }
	};
}

export function buildLog(slug: string, d: Schemas['DeploymentView']): string {
	const wordpress = [
		'#1 [internal] load build definition from Dockerfile',
		'#2 [1/4] FROM docker.io/library/wordpress:php8.4-apache',
		'#3 [2/4] COPY keelhost /opt/keelhost'
	];
	// Only a template is built without a commit.
	if (!d.source_commit) return (d.finished_at ? [...wordpress, `Built ${d.image_digest}`] : wordpress).join('\n');
	const lines = [
		`Cloning https://github.com/acme/${slug}.git (main)`,
		`Checked out ${d.source_commit}`,
		'note: found Next.js with Node.js 26, npm',
		'note: it starts with `next start` and has to listen on port 3000, which is also in the PORT variable',
		'Step 1/10 : FROM docker.io/library/node:26-slim',
		'Step 3/10 : WORKDIR /app',
		'Step 4/10 : COPY deps/ ./',
		'Step 5/10 : RUN npm ci',
		' ---> Using cache',
		'Step 6/10 : COPY app/ ./',
		'Step 9/10 : RUN npm run build'
	];
	if (d.error) return [...lines, 'Error: Cannot find module "./theme"', `ERROR: ${d.error}`].join('\n');
	if (!d.finished_at) return lines.slice(0, 7).join('\n');
	return [...lines, 'Build complete', `Built ${d.image_digest}`].join('\n');
}

/** The newest output of a running app: one line every few seconds. */
export function runtimeLog(slug: string, port: number, count: number, since: number, until: number, down: boolean) {
	const EVERY = 7;
	const PATHS = ['/', '/about', '/assets/app.css', '/health', '/posts/42', '/favicon.ico'];
	const last = Math.floor(until / EVERY);
	const first = Math.max(Math.ceil(since / EVERY) + 1, last - count + 2);
	const line = (at: number, text: string, stderr = false): Schemas['LogLineView'] => ({
		at: new Date(at * 1000).toISOString(),
		stderr,
		text
	});
	const lines = [line(since, `${slug} listening on port ${port}`)];
	for (let n = first; n <= last; n++) {
		const r = parseInt(hex(n, 6), 16);
		if (down) lines.push(line(n * EVERY, 'Error: cannot reach [DATABASE_URL]: connection refused', true));
		else if (r % 23 === 0) lines.push(line(n * EVERY, 'warning: slow request (812 ms)', true));
		else lines.push(line(n * EVERY, `GET ${PATHS[r % PATHS.length]} 200 ${(r % 40) + 3}ms`));
	}
	return lines.slice(-count);
}
