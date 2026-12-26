// Passkeys in the browser: turns the panel's options into WebAuthn calls and
// the answers back into JSON. Binary values travel as base64url (ADR-0021).
import type { Schemas } from '#lib/panel.svelte.ts';

const demo = import.meta.env.MODE === 'demo';

/**
 * True if this browser can use passkeys at the address the panel is open at.
 * Browsers offer none for IP addresses or for plain HTTP except localhost.
 */
export function passkeysSupported(): boolean {
	if (demo) return true;
	return (
		isSecureContext &&
		!/^[\d.]+$|:/.test(location.hostname) &&
		'AuthenticatorAttestationResponse' in window &&
		'getPublicKey' in AuthenticatorAttestationResponse.prototype
	);
}

function decode(value: string): Uint8Array<ArrayBuffer> {
	const text = atob(value.replaceAll('-', '+').replaceAll('_', '/'));
	return Uint8Array.from(text, (c) => c.charCodeAt(0));
}

function encode(value: ArrayBuffer): string {
	const text = String.fromCharCode(...new Uint8Array(value));
	return btoa(text).replaceAll('+', '-').replaceAll('/', '_').replaceAll('=', '');
}

const allowed = (list: Schemas['PasskeyRef'][]): PublicKeyCredentialDescriptor[] =>
	list.map(({ id, transports }) => ({
		type: 'public-key',
		id: decode(id),
		transports: transports as AuthenticatorTransport[]
	}));

/** What went wrong, in words for the user. */
function explain(err: unknown): Error {
	const name = err instanceof DOMException ? err.name : '';
	if (name === 'InvalidStateError') return new Error('This device already has a passkey for your account.');
	if (name === 'NotAllowedError')
		return new Error('No passkey was used. The request was cancelled, timed out, or found no passkey.');
	return new Error('This browser or device could not use a passkey here.');
}

/** Asks the device for a new passkey. Throws a readable error. */
export async function createPasskey(
	options: Schemas['PasskeyCreation'],
	name: string
): Promise<Schemas['PasskeyCreated']> {
	if (demo) {
		const empty = { client_data_json: '', authenticator_data: '', public_key: '' };
		return { name, ...empty, algorithm: -7, transports: [] };
	}
	const { username } = options;
	let made: Credential | null;
	try {
		made = await navigator.credentials.create({
			publicKey: {
				challenge: decode(options.challenge),
				rp: { id: options.rp_id, name: 'Keelhost' },
				user: { id: decode(options.user_id), name: username, displayName: username },
				pubKeyCredParams: options.algorithms.map((alg) => ({ type: 'public-key', alg })),
				excludeCredentials: allowed(options.exclude),
				authenticatorSelection: {
					residentKey: 'required',
					requireResidentKey: true,
					userVerification: 'required'
				},
				attestation: 'none',
				timeout: options.timeout_ms
			}
		});
	} catch (err) {
		throw explain(err);
	}
	const answer = (made as PublicKeyCredential | null)?.response as AuthenticatorAttestationResponse | undefined;
	const key = answer?.getPublicKey();
	if (!answer || !key) throw explain(null);
	return {
		name,
		client_data_json: encode(answer.clientDataJSON),
		authenticator_data: encode(answer.getAuthenticatorData()),
		public_key: encode(key),
		algorithm: answer.getPublicKeyAlgorithm(),
		transports: answer.getTransports()
	};
}

/** Asks the user to confirm with a passkey. Throws a readable error. */
export async function usePasskey(options: Schemas['PasskeyRequest']): Promise<Schemas['PasskeyAnswer']> {
	if (demo) return { id: '', client_data_json: '', authenticator_data: '', signature: '' };
	let got: Credential | null;
	try {
		got = await navigator.credentials.get({
			publicKey: {
				challenge: decode(options.challenge),
				rpId: options.rp_id,
				allowCredentials: allowed(options.credentials),
				userVerification: 'required',
				timeout: options.timeout_ms
			}
		});
	} catch (err) {
		throw explain(err);
	}
	const credential = got as PublicKeyCredential | null;
	if (!credential) throw explain(null);
	const answer = credential.response as AuthenticatorAssertionResponse;
	return {
		id: encode(credential.rawId),
		client_data_json: encode(answer.clientDataJSON),
		authenticator_data: encode(answer.authenticatorData),
		signature: encode(answer.signature),
		user_handle: answer.userHandle ? encode(answer.userHandle) : null
	};
}
