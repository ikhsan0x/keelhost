// Signing in and account security in a real browser (ADR-0021): setup, a
// passkey on a virtual device, step-up, a new authenticator, sessions, API
// tokens (ADR-0034), the public address (ADR-0035), a plan from an AI app over
// MCP (ADR-0036) and `keel recover`. run.sh starts the panel and sets the
// environment:
//
//   PANEL_URL    http://localhost:<port>
//   SETUP_TOKEN  from `keel bootstrap-token`
//   KEEL         the keel binary, to run `keel recover`
//   STATE_DB     the panel's state.db, to let a step-up run out
//   SHOTS_DIR    where screenshots go
import assert from 'node:assert/strict';
import { execFileSync } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { request } from 'node:http';
import { dirname, join } from 'node:path';
import { chromium } from 'playwright';
import { authenticator } from '../lib/totp.mjs';

const { PANEL_URL, SETUP_TOKEN, KEEL, STATE_DB, SHOTS_DIR = 'screenshots' } = process.env;
const USERNAME = 'owner';
const PASSWORD = 'correct horse battery staple';
const NEW_PASSWORD = 'a different long password';
mkdirSync(SHOTS_DIR, { recursive: true });

// The Chrome that is already on the machine; nothing is downloaded.
const browser = await chromium.launch({ channel: 'chrome' });
const problems = [];

/** A browser of its own, with a device that can hold passkeys. */
async function open() {
	const context = await browser.newContext({ baseURL: PANEL_URL, viewport: { width: 1280, height: 900 } });
	context.setDefaultTimeout(15_000);
	const page = await context.newPage();
	page.on('pageerror', (e) => problems.push(String(e)));
	page.on('console', (m) => {
		// Chrome logs every 4xx answer; those are part of the test.
		if (m.type() === 'error' && !m.text().startsWith('Failed to load resource')) problems.push(m.text());
	});
	page.on('response', (r) => r.status() >= 500 && problems.push(`${r.status()} ${r.url()}`));
	const cdp = await context.newCDPSession(page);
	await cdp.send('WebAuthn.enable');
	const options = {
		protocol: 'ctap2',
		transport: 'internal',
		hasResidentKey: true,
		hasUserVerification: true,
		isUserVerified: true,
		automaticPresenceSimulation: true
	};
	const { authenticatorId } = await cdp.send('WebAuthn.addVirtualAuthenticator', { options });
	const device = (method, params = {}) => cdp.send(`WebAuthn.${method}`, { authenticatorId, ...params });
	return { page, device };
}

const { page, device } = await open();
const button = (name, on = page) => on.getByRole('button', { name, exact: true });
const toast = (text) => page.getByText(text).first().waitFor();
// Not just any alert: a toast from an earlier step is one too.
const formError = () => page.locator('form').getByRole('alert').waitFor();
const authenticatorLink = () => page.locator('a[href^="otpauth:"]').getAttribute('href');
const me = async () => (await page.request.get('/api/auth/me')).json();

/** A picture, and a check that nothing sticks out sideways on a phone. */
async function look(name) {
	await page.screenshot({ path: join(SHOTS_DIR, `${name}.png`), fullPage: true });
	await page.setViewportSize({ width: 360, height: 740 });
	const extra = await page.evaluate(() => document.documentElement.scrollWidth - innerWidth);
	await page.screenshot({ path: join(SHOTS_DIR, `${name}-phone.png`), fullPage: true });
	await page.setViewportSize({ width: 1280, height: 900 });
	assert.ok(extra <= 0, `${name} is ${extra}px too wide for a phone`);
}

async function step(name, run) {
	const from = Date.now();
	try {
		await run();
	} catch (e) {
		await page.screenshot({ path: join(SHOTS_DIR, 'failed.png'), fullPage: true }).catch(() => {});
		console.error(`FAIL ${name}\n${e.stack}\n${problems.join('\n')}`);
		await browser.close();
		process.exit(1);
	}
	console.log(`ok   ${name} (${Date.now() - from} ms)`);
}

/** Calls the API as a script does: outside the browser, with a token. */
async function script(token, path, method = 'GET') {
	const answer = await fetch(new URL(path, PANEL_URL), { method, headers: { Authorization: `Bearer ${token}` } });
	return { status: answer.status, body: await answer.json() };
}

let code;
let apiToken;

await step('first setup with a QR code', async () => {
	await page.goto('/setup');
	await page.getByLabel('Setup token').fill(SETUP_TOKEN);
	await page.getByLabel('Username').fill(USERNAME);
	await button('Continue').click();
	await page.getByRole('img', { name: 'QR code' }).waitFor();
	code = authenticator(await authenticatorLink());
	await look('setup');
	await page.getByLabel(/^Password/).fill(PASSWORD);
	await page.getByLabel('Code from the app').fill(await code());
	await button('Create account').click();
	const codes = await page.locator('pre').textContent();
	assert.equal(codes.trim().split('\n').length, 10);
	await button('I saved them').click();
	await page.getByRole('heading', { level: 1 }).waitFor();
});

await step('add a passkey in Settings', async () => {
	await page.goto('/settings');
	await page.getByLabel('Name of this device').fill('Test laptop');
	await button('Add a passkey').click();
	await toast('Test laptop added.');
	await page.getByText(/^localhost · added/).waitFor();
	const { credentials } = await device('getCredentials');
	assert.equal(credentials.length, 1);
	assert.equal(credentials[0].rpId, 'localhost');
	assert.ok(credentials[0].isResidentCredential);
	await look('settings');
	// The same device a second time is refused by the browser.
	await page.getByLabel('Name of this device').fill('Again');
	await button('Add a passkey').click();
	await toast('This device already has a passkey for your account.');
});

await step('sign in with password and passkey', async () => {
	await button('Sign out').click();
	await button('Sign in with a passkey').waitFor();
	await look('login');
	await page.getByLabel('Username').fill(USERNAME);
	await page.getByLabel('Password', { exact: true }).fill('not the password');
	await button('Sign in with a passkey').click();
	await formError();
	await page.getByLabel('Password', { exact: true }).fill(PASSWORD);
	await button('Sign in with a passkey').click();
	await page.waitForURL((u) => u.pathname === '/');
	assert.equal((await me()).signed_in_with, 'passkey');
});

await step('confirm an action with the passkey', async () => {
	execFileSync('sqlite3', [STATE_DB, '.timeout 5000', 'UPDATE sessions SET step_up_at = 0']);
	await page.goto('/settings');
	await button('Make new codes').first().click();
	await page.getByRole('dialog').getByRole('button', { name: 'Make new codes' }).click();
	await button('Use a passkey').waitFor();
	await page.screenshot({ path: join(SHOTS_DIR, 'step-up.png') });
	await button('Use a passkey').click();
	await page.getByRole('heading', { name: 'Save your new recovery codes' }).waitFor();
	await button('I saved them').click();
});

await step('replace the authenticator', async () => {
	await button('Replace').click();
	const next = authenticator(await authenticatorLink());
	await page.screenshot({ path: join(SHOTS_DIR, 'authenticator.png') });
	await page.getByLabel('Code from the new app').fill('000000');
	await button('Use the new app').click();
	await formError();
	await page.getByLabel('Code from the new app').fill(await next());
	await button('Use the new app').click();
	await toast(/New authenticator in use/);
	code = next;
});

await step('see and end another session', async () => {
	const other = await open();
	await other.page.goto('/login');
	await button('Use a code instead', other.page).click();
	await other.page.getByLabel('Username').fill(USERNAME);
	await other.page.getByLabel('Password', { exact: true }).fill(PASSWORD);
	await other.page.getByLabel(/Authenticator code/).fill(await code());
	await button('Sign in', other.page).click();
	await other.page.waitForURL((u) => u.pathname === '/');
	await page.reload();
	await button('Sign out the others').click();
	await toast('Every other session is signed out.');
	await other.page.goto('/settings');
	await other.page.waitForURL((u) => u.pathname === '/login');
	await other.page.context().close();
});

await step('make an API token and use it in a script', async () => {
	execFileSync('sqlite3', [STATE_DB, '.timeout 5000', 'UPDATE sessions SET step_up_at = 0']);
	const create = () => button('Create token').click();
	await button('New token').click();
	await page.getByLabel('Name', { exact: true }).fill('nightly check');
	await create();
	await formError();
	await page.getByRole('checkbox', { name: /^Read / }).check();
	await page.screenshot({ path: join(SHOTS_DIR, 'new-token.png') });
	await create();
	await button('Use a passkey').click();
	await page.getByRole('heading', { name: 'Copy nightly check' }).waitFor();
	apiToken = (await page.locator('pre[data-token]').textContent()).trim();
	assert.match(apiToken, /^keelhost_[a-z2-7]{52}$/);
	await page.screenshot({ path: join(SHOTS_DIR, 'token.png') });
	await button('I copied it').click();

	const own = await script(apiToken, '/api/token');
	assert.deepEqual([own.status, own.body.name, own.body.rights], [200, 'nightly check', ['read']]);
	assert.equal((await script(apiToken, '/api/apps')).status, 200);
	assert.equal((await script(apiToken, '/api/account')).body.error, 'not_for_tokens');
	assert.equal((await script(apiToken, '/api/backups/run', 'POST')).body.error, 'missing_right');
	await page.reload();
	await page.getByText(/^last used /).waitFor();
	assert.ok(!(await page.content()).includes(apiToken));
	await look('tokens');
});

await step('open and close the public address', async () => {
	const card = page.locator('section', { has: page.getByRole('heading', { name: 'Public address' }) });
	const outside = (path, method = 'POST') =>
		new Promise((done, fail) => {
			const headers = { host: 'hooks.example.com', authorization: `Bearer ${apiToken}` };
			request({ host: '127.0.0.1', port: 8471, path, method, headers }, (r) => {
				r.resume();
				done(r.statusCode);
			})
				.on('error', fail)
				.end();
		});
	await card.getByText('Closed', { exact: true }).waitFor();
	assert.equal(await outside('/api/apps/blog/deploy'), 404);
	await card.getByLabel('A name that no app uses').fill('hooks.example.com');
	await button('Open address').click();
	await card.getByText('https://hooks.example.com').waitFor();
	await look('public-address');
	// The token may only read, so a deploy is refused, and nothing else is there.
	assert.equal(await outside('/api/apps/blog/deploy'), 403);
	assert.equal(await outside('/api/apps', 'GET'), 404);
	assert.equal(await outside('/login', 'GET'), 404);
	await card.getByRole('button', { name: 'Close', exact: true }).click();
	await button('Close it').click();
	await card.getByText('Closed', { exact: true }).waitFor();
	assert.equal(await outside('/api/apps/blog/deploy'), 404);
});

await step('an AI app proposes a plan, and the owner dismisses it', async () => {
	const source = { kind: 'oci_image', image: 'ghcr.io/acme/blog:1' };
	const app = { slug: 'blog', source, internal_port: 8080, domains: ['blog.example.com'] };
	const made = await page.request.post('/api/apps', { headers: { Origin: PANEL_URL }, data: app });
	assert.equal(made.status(), 201, await made.text());

	const env = { ...process.env, KEELHOST_MCP_TOKEN_FILE: join(dirname(STATE_DB), 'mcp', 'token') };
	const keel = (args, input) =>
		execFileSync(KEEL, args, { env, input, encoding: 'utf8', stdio: ['pipe', 'pipe', 'ignore'] });
	keel(['mcp', 'token'], apiToken);
	const plan = { summary: 'There is <b>newer</b> code', steps: [{ action: 'redeploy', app: 'blog' }] };
	const params = { name: 'propose_plan', arguments: plan };
	const { result } = JSON.parse(
		keel(['mcp'], `${JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params })}\n`)
	);
	assert.equal(result.isError, false, result.content[0].text);

	await page.goto('/assistant');
	await page.getByRole('heading', { name: 'Proposal · blog' }).waitFor();
	await page.getByText('over MCP with the API token nightly check').waitFor();
	await page.getByText('There is <b>newer</b> code').waitFor();
	await look('proposal');
	await button('Dismiss').click();
	await toast('Plan dismissed.');
	await page.getByText('Dismissed', { exact: true }).waitFor();
});

await step('keel recover replaces every way in', async () => {
	const token = execFileSync(KEEL, ['recover'], { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] }).trim();
	assert.equal((await script(apiToken, '/api/token')).body.error, 'bad_token');
	await page.goto('/');
	await page.waitForURL((u) => u.pathname === '/login');
	await page.getByRole('link', { name: 'Recover the account' }).click();
	await look('recover');
	await page.getByLabel('Recovery token').fill(token);
	await button('Continue').click();
	code = authenticator(await authenticatorLink());
	await look('recover-new');
	await page.getByLabel(/^New password/).fill(NEW_PASSWORD);
	await page.getByLabel('Code from the app').fill(await code());
	await button('Reset the account').click();
	await button('I saved them').click();
	await page.goto('/settings');
	await page.getByText('You have no passkeys yet.').waitFor();
	await page.getByText('There are no API tokens.').waitFor();
	await button('Sign out').click();
	await page.getByLabel(/Authenticator code/).waitFor();
	assert.equal(await button('Sign in with a passkey').count(), 0);
	await page.getByLabel('Username').fill(USERNAME);
	await page.getByLabel('Password', { exact: true }).fill(NEW_PASSWORD);
	await page.getByLabel(/Authenticator code/).fill(await code());
	await button('Sign in').click();
	await page.waitForURL((u) => u.pathname === '/');
});

await step('no errors in the browser or the panel', async () => {
	assert.deepEqual(problems, []);
	const audit = await (await page.request.get('/api/audit/verify')).json();
	assert.equal(audit.intact, true);
});
await browser.close();
