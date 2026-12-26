// An authenticator app for the browser tests: RFC 6238 codes from the
// otpauth:// URI the panel shows.
import { createHmac } from 'node:crypto';

function base32(s) {
	const abc = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
	let bits = '';
	for (const c of s.replace(/=+$/, '').toUpperCase()) {
		const v = abc.indexOf(c);
		if (v < 0) throw new Error('bad base32');
		bits += v.toString(2).padStart(5, '0');
	}
	const out = [];
	for (let i = 0; i + 8 <= bits.length; i += 8) out.push(parseInt(bits.slice(i, i + 8), 2));
	return Buffer.from(out);
}

/** Reads the URI as scanning the QR code does; the result makes codes. */
export function authenticator(uri) {
	const q = new URL(uri).searchParams;
	const key = base32(q.get('secret'));
	const digits = Number(q.get('digits') ?? 6);
	const period = Number(q.get('period') ?? 30);
	const algo = (q.get('algorithm') ?? 'SHA1').toLowerCase();
	let last = -1;
	// A fresh code: the server refuses a step that was already used, so this
	// waits for the next step when needed.
	return async function code() {
		let step = Math.floor(Date.now() / 1000 / period);
		while (step <= last) {
			await new Promise((r) => setTimeout(r, 1000));
			step = Math.floor(Date.now() / 1000 / period);
		}
		last = step;
		const msg = Buffer.alloc(8);
		msg.writeBigUInt64BE(BigInt(step));
		const h = createHmac(algo, key).update(msg).digest();
		const off = h[h.length - 1] & 0xf;
		const n = (h.readUInt32BE(off) & 0x7fffffff) % 10 ** digits;
		return String(n).padStart(digits, '0');
	};
}
