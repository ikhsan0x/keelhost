// Browser test of the Keelhost panel on a real server, through an SSH
// tunnel (docs/runbooks/e2e-vultr.md). Prints "RESULT<TAB>status<TAB>name<TAB>detail"
// lines that e2e.sh collects.
//
// Environment:
//   PANEL_URL        http://localhost:8470 (the tunnel)
//   SETUP_TOKEN      from `keel bootstrap-token`
//   SERVER_IP        public IPv4; app domains are e2e-<kind>.<ip-with-dashes>.sslip.io
//   SERVER_IP6       public IPv6, if any
//   SHOTS_DIR        where screenshots go
//   E2E_DIR          where the backup password is kept for `keel restore`
//   E2E_GIT_URL      public Git repository with a Dockerfile (optional)
//   E2E_STATIC_URL   public Git repository with an index.html (optional)
//   E2E_S3_*         optional backup target; without it backups are skipped
import { randomBytes } from 'node:crypto';
import { mkdirSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { chromium } from 'playwright';
import { authenticator } from '../lib/totp.mjs';

const env = process.env;
const BASE = env.PANEL_URL ?? 'http://localhost:8470';
const SHOTS = env.SHOTS_DIR ?? 'screenshots';
const DASH = (env.SERVER_IP ?? '127.0.0.1').replaceAll('.', '-');
const GIT_URL = env.E2E_GIT_URL || 'https://github.com/docker/welcome-to-docker';
const STATIC_URL = env.E2E_STATIC_URL || 'https://github.com/mdn/beginner-html-site';
const USERNAME = 'e2e-admin';
const PASSWORD = randomBytes(18).toString('base64url');
mkdirSync(SHOTS, { recursive: true });

let failed = 0;
function result(status, name, detail = '') {
	if (status === 'FAIL') failed++;
	const clean = String(detail).replace(/[\t\n]+/g, ' ').slice(0, 400);
	console.log(`RESULT\t${status}\t${name}\t${clean}`);
}

/** Makes codes once the setup page has shown its secret. */
let code;

// --- browser ---------------------------------------------------------------
const browser = await chromium.launch();
const context = await browser.newContext({ baseURL: BASE, viewport: { width: 1280, height: 900 } });
const page = await context.newPage();
const consoleErrors = [];
page.on('console', (m) => m.type() === 'error' && consoleErrors.push(m.text()));
page.on('pageerror', (e) => consoleErrors.push(String(e)));
const serverErrors = [];
// The panel asks /api/auth/me on load to find out whether someone is signed
// in; while signed out that answers 401, and Chromium logs every 4xx as a
// "Failed to load resource" console error. Those are expected, any other is not.
let expected401 = 0;
const clientErrors = [];
page.on('response', (r) => {
	const status = r.status();
	if (status >= 500) serverErrors.push(`${status} ${r.url()}`);
	else if (status === 401 && new URL(r.url()).pathname === '/api/auth/me') expected401++;
	else if (status >= 400) clientErrors.push(`${status} ${r.url()}`);
});
function unexpectedConsoleErrors() {
	let skip = expected401;
	return consoleErrors.filter((m) => {
		if (skip > 0 && /Failed to load resource: .* 401 /.test(m)) {
			skip--;
			return false;
		}
		return true;
	});
}

async function shot(name) {
	await page.screenshot({ path: join(SHOTS, `${name}.png`), fullPage: true }).catch(() => {});
}

// JSON API calls share the browser's session cookie. The panel accepts
// writes only with a same-origin Origin header, as a browser sends it.
async function call(method, path, body) {
	const r = await context.request.fetch(path, {
		method,
		data: body,
		headers: { Origin: BASE, 'Content-Type': 'application/json' },
		failOnStatusCode: false,
	});
	let json = null;
	try {
		json = await r.json();
	} catch {}
	return { status: r.status(), json };
}
// Writes that need a recent second factor get one, then are retried.
async function write(method, path, body) {
	let r = await call(method, path, body);
	if (r.status === 403 && r.json?.error === 'step_up_required') {
		const s = await call('POST', '/api/auth/step-up', { code: await code() });
		if (s.status !== 200) return s;
		r = await call(method, path, body);
	}
	return r;
}
async function waitJob(id, minutes) {
	const end = Date.now() + minutes * 60_000;
	let job = null;
	while (Date.now() < end) {
		job = (await call('GET', `/api/jobs/${id}`)).json;
		if (job && (job.state === 'succeeded' || job.state === 'failed')) return job;
		await new Promise((r) => setTimeout(r, 5000));
	}
	return job ?? { state: 'timeout' };
}

async function step(name, fn) {
	try {
		await fn();
	} catch (e) {
		result('FAIL', name, e?.message ?? e);
		await shot(`error-${name.replace(/\W+/g, '-')}`);
	}
}

// 1. First account through the setup page.
await step('setup page', async () => {
	await page.goto('/setup');
	await page.getByLabel('Setup token').fill(env.SETUP_TOKEN ?? '');
	await page.getByLabel('Username').fill(USERNAME);
	await page.getByRole('button', { name: 'Continue' }).click();
	const link = page.locator('a[href^="otpauth:"]');
	code = authenticator(await link.getAttribute('href', { timeout: 15000 }));
	await shot('setup-totp');
	await page.getByLabel(/^Password/).fill(PASSWORD);
	await page.getByLabel('Code from the app').fill(await code());
	await page.getByRole('button', { name: 'Create account' }).click();
	const codes = await page.locator('pre').textContent({ timeout: 15000 });
	const n = codes.trim().split('\n').length;
	await page.getByRole('button', { name: 'I saved them' }).click();
	await page.waitForURL((u) => !u.pathname.startsWith('/setup'), { timeout: 15000 });
	result('PASS', 'browser: first account setup', `${n} recovery codes shown`);
});

// 2. Sign out, then sign in through the login page.
await step('login page', async () => {
	await call('POST', '/api/auth/logout');
	await context.clearCookies();
	await page.goto('/login');
	await page.getByLabel('Username').fill(USERNAME);
	await page.getByLabel('Password', { exact: true }).fill(PASSWORD);
	await page.getByLabel(/Authenticator code/).fill(await code());
	await page.getByRole('button', { name: 'Sign in' }).click();
	await page.waitForURL((u) => !u.pathname.startsWith('/login'), { timeout: 15000 });
	const me = await call('GET', '/api/auth/me');
	if (me.status !== 200) throw new Error(`/api/auth/me answered ${me.status}`);
	result('PASS', 'browser: sign in with password and TOTP', `signed in as ${me.json.username}`);
});

// 3. Every page renders without errors.
const pages = [
	['/', 'apps'],
	['/dashboard', 'dashboard'],
	['/volumes', 'volumes'],
	['/jobs', 'jobs'],
	['/alerts', 'alerts'],
	['/audit', 'audit'],
	['/assistant', 'assistant'],
	['/backups', 'backups'],
	['/settings', 'settings'],
];
for (const [path, name] of pages) {
	await step(`page ${path}`, async () => {
		const before = consoleErrors.length + serverErrors.length;
		const r = await page.goto(path);
		await page.waitForLoadState('networkidle');
		await shot(`page-${name}`);
		const heading = await page.locator('h1').first().textContent({ timeout: 10000 });
		const after = consoleErrors.length + serverErrors.length;
		if (!r?.ok() || after > before) {
			throw new Error(`HTTP ${r?.status()}, errors: ${[...consoleErrors, ...serverErrors].slice(before).join('; ')}`);
		}
		result('PASS', `browser: page ${path}`, `"${heading.trim()}"`);
	});
}

// 4. Server addresses, then three apps: image + volume, Git + Dockerfile, static site.
await step('server addresses', async () => {
	const body = { public_ipv4: env.SERVER_IP ?? null, public_ipv6: env.SERVER_IP6 || null };
	const r = await write('PUT', '/api/settings/addresses', body);
	if (r.status >= 300) throw new Error(`HTTP ${r.status}: ${r.json?.message}`);
	result('PASS', 'api: server addresses saved', `${body.public_ipv4} ${body.public_ipv6 ?? ''}`);
});

const apps = [
	{
		slug: 'e2e-image',
		source: { kind: 'oci_image', image: 'nginxinc/nginx-unprivileged:alpine' },
		internal_port: 8080,
		volume: { path: '/data', size_mib: 64 },
		minutes: 10,
	},
	{
		slug: 'e2e-git',
		source: { kind: 'git_dockerfile', url: GIT_URL, branch: 'main' },
		internal_port: 3000,
		limits: { memory_mib: 768, cpu_millis: 1000, pids: 512 },
		minutes: 25,
	},
	{ slug: 'e2e-static', source: { kind: 'static_site', url: STATIC_URL, branch: 'main' }, minutes: 10 },
];
for (const app of apps) {
	await step(`deploy ${app.slug}`, async () => {
		const { minutes, ...spec } = app;
		const body = { ...spec, domains: [`${app.slug}.${DASH}.sslip.io`] };
		const c = await write('POST', '/api/apps', body);
		if (c.status >= 300) throw new Error(`create: HTTP ${c.status}: ${c.json?.message}`);
		const d = await write('POST', `/api/apps/${app.slug}/deploy`);
		if (d.status !== 202) throw new Error(`deploy: HTTP ${d.status}: ${d.json?.message}`);
		const t0 = Date.now();
		const job = await waitJob(d.json.id, minutes);
		const secs = Math.round((Date.now() - t0) / 1000);
		const detail = (await call('GET', `/api/apps/${app.slug}`)).json;
		const dep = detail?.deployments?.[0];
		if (app.source.kind !== 'oci_image' && dep) {
			const log = await call('GET', `/api/apps/${app.slug}/deployments/${dep.id}/build-log`);
			writeFileSync(join(SHOTS, `build-log-${app.slug}.txt`), log.json?.log ?? `HTTP ${log.status}`);
		}
		await page.goto(`/apps/${app.slug}`);
		await page.waitForLoadState('networkidle');
		await shot(`app-${app.slug}`);
		if (job.state !== 'succeeded' || dep?.state !== 'live') {
			throw new Error(`job ${job.state} (${job.last_error ?? ''}), deployment ${dep?.state} (${dep?.error ?? ''}) after ${secs} s`);
		}
		const extra = dep.source_commit ? `, commit ${dep.source_commit.slice(0, 10)}` : '';
		result('PASS', `deploy ${app.slug} (${app.source.kind})`, `live after ${secs} s${extra}`);
	});
}

// 5. Disk space: a larger volume, old images, and a volume nobody needs.
async function change(method, path, body, minutes = 3) {
	const r = await write(method, path, body);
	if (r.status !== 202) throw new Error(`${method} ${path}: HTTP ${r.status}: ${r.json?.message}`);
	const job = await waitJob(r.json.id, minutes);
	if (job.state !== 'succeeded') throw new Error(`${job.kind}: ${job.state} (${job.last_error ?? ''})`);
}
// The panel looks at the volumes once a minute, and after every change.
async function findVolume(app, wanted) {
	const end = Date.now() + 90_000;
	for (;;) {
		const list = (await call('GET', '/api/volumes')).json?.volumes ?? [];
		const found = list.find((v) => v.app === app && !v.database);
		if (wanted(found)) return found;
		if (Date.now() > end) throw new Error(`the volume of ${app} is ${JSON.stringify(found)}`);
		await new Promise((r) => setTimeout(r, 3000));
	}
}
const MIB = 1024 * 1024;
await step('larger volume', async () => {
	await change('POST', '/api/apps/e2e-image/volume/grow', { size_mib: 128 });
	// e2e.sh checks afterwards that the filesystem followed.
	const v = await findVolume('e2e-image', (v) => v?.mounted && v.size_bytes === 128 * MIB);
	const app = (await call('GET', '/api/apps/e2e-image')).json;
	if (!app?.live || app.volume?.size_mib !== 128) throw new Error(`the app shows ${JSON.stringify(app?.volume)}`);
	result('PASS', 'volume made larger in use', `${Math.round(v.size_bytes / MIB)} MiB, app still live`);
});
await step('delete a volume', async () => {
	const slug = 'e2e-gone';
	const source = { kind: 'oci_image', image: 'nginxinc/nginx-unprivileged:alpine' };
	const spec = { slug, source, internal_port: 8080, domains: [`${slug}.${DASH}.sslip.io`] };
	const c = await write('POST', '/api/apps', { ...spec, volume: { path: '/data', size_mib: 64 } });
	if (c.status >= 300) throw new Error(`create: HTTP ${c.status}: ${c.json?.message}`);
	await change('POST', `/api/apps/${slug}/deploy`, undefined, 10);
	await findVolume(slug, (v) => v?.mounted);
	const early = await write('DELETE', `/api/volumes/${slug}/app`);
	if (early.status !== 409) throw new Error(`deleting it while in use answered ${early.status}`);
	await change('DELETE', `/api/apps/${slug}`);
	await findVolume(slug, (v) => v && !v.attached && !v.busy);
	await change('DELETE', `/api/volumes/${slug}/app`);
	await findVolume(slug, (v) => !v);
	result('PASS', 'volume deleted after its app', 'refused while the app was there');
});
await step('old images', async () => {
	const before = await call('GET', '/api/images');
	if (before.status !== 200) throw new Error(`HTTP ${before.status}: ${before.json?.message}`);
	await change('POST', '/api/images/clean');
	const after = (await call('GET', '/api/images')).json;
	const live = await Promise.all(apps.map(async (a) => (await call('GET', `/api/apps/${a.slug}`)).json?.live));
	if (after.removable !== 0) throw new Error(`${after.removable} images are still not needed`);
	if (after.count < 2) throw new Error(`only ${after.count} images are left`);
	result('PASS', 'old images removed', `${before.json.count} -> ${after.count}, ${live.filter(Boolean).length} apps live`);
	await page.goto('/volumes');
	await page.waitForLoadState('networkidle');
	await shot('page-storage-after');
});

// 6. The assistant's own checks, with real samples and no AI provider.
await step('assistant check', async () => {
	const started = await write('POST', '/api/assistant/runs', {});
	if (started.status !== 202) throw new Error(`HTTP ${started.status}: ${started.json?.message}`);
	const end = Date.now() + 90_000;
	let run = started.json;
	while (run.state === 'running' && Date.now() < end) {
		await new Promise((r) => setTimeout(r, 1000));
		run = (await call('GET', `/api/assistant/runs/${run.id}`)).json;
	}
	const critical = (run.findings ?? []).filter((f) => f.severity === 'critical');
	if (run.state !== 'done' || critical.length) {
		throw new Error(`run ${run.state}: ${run.error ?? critical.map((f) => f.title).join('; ')}`);
	}
	await page.goto('/assistant');
	await page.waitForLoadState('networkidle');
	await shot('page-assistant-after');
	result('PASS', 'api: assistant check on healthy apps', `${run.findings.length} finding(s), none critical`);
});

// 7. The audit log hash chain verifies.
await step('audit verify', async () => {
	const r = await call('GET', '/api/audit/verify');
	if (r.status !== 200 || !r.json?.intact) throw new Error(`HTTP ${r.status}: ${JSON.stringify(r.json)}`);
	result('PASS', 'api: audit log verifies', 'hash chain intact');
});

// 8. Optional: a backup to the given S3/R2 bucket.
if (env.E2E_S3_ENDPOINT && env.E2E_S3_BUCKET && env.E2E_S3_ACCESS_KEY_ID && env.E2E_S3_SECRET_ACCESS_KEY) {
	await step('backup', async () => {
		const password = randomBytes(24).toString('base64url');
		const target = {
			endpoint: env.E2E_S3_ENDPOINT,
			bucket: env.E2E_S3_BUCKET,
			prefix: `keelhost-e2e/${env.GITHUB_RUN_ID ?? 'local'}-${env.E2E_OS ?? 'os'}`,
			region: env.E2E_S3_REGION || 'auto',
			access_key_id: env.E2E_S3_ACCESS_KEY_ID,
			secret_access_key: env.E2E_S3_SECRET_ACCESS_KEY,
			password,
		};
		const t = await write('PUT', '/api/backups/target', target);
		if (t.status >= 300) throw new Error(`target: HTTP ${t.status}: ${t.json?.message}`);
		if (env.E2E_DIR) writeFileSync(join(env.E2E_DIR, 'backup-password'), password, { mode: 0o600 });
		const run = await write('POST', '/api/backups/run');
		if (run.status >= 300) throw new Error(`run: HTTP ${run.status}: ${run.json?.message}`);
		const end = Date.now() + 10 * 60_000;
		let done = null;
		while (Date.now() < end && !done) {
			await new Promise((r) => setTimeout(r, 5000));
			const o = (await call('GET', '/api/backups')).json;
			const mine = o?.runs?.find((x) => x.id === run.json.run_id);
			if (mine && mine.state !== 'running') done = mine;
		}
		if (done?.state !== 'succeeded') throw new Error(`backup run ${done?.state ?? 'timeout'}: ${done?.error ?? ''}`);
		const snaps = await call('GET', '/api/backups/snapshots');
		const n = Array.isArray(snaps.json) ? snaps.json.length : 0;
		if (n < 1) throw new Error(`no snapshots listed: ${JSON.stringify(snaps.json).slice(0, 200)}`);
		await page.goto('/backups');
		await page.waitForLoadState('networkidle');
		await shot('page-backups-after');
		result('PASS', 'backup to S3', `${n} snapshot(s)`);
	});
}

const unexpected = unexpectedConsoleErrors();
if (unexpected.length || serverErrors.length) {
	const detail = [...unexpected, ...serverErrors, ...clientErrors.map((e) => `(HTTP ${e})`)];
	result('FAIL', 'browser: no console or server errors', detail.join('; '));
} else {
	result('PASS', 'browser: no console or server errors', `none (${expected401} expected 401 from /api/auth/me while signed out)`);
}
await browser.close();
process.exit(failed ? 1 : 0);
