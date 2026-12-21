import tailwindcss from '@tailwindcss/vite';
import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig, loadEnv } from 'vite';

// SvelteKit 3 takes its configuration here; svelte.config.js is no longer read.
// `--mode demo` builds the static demo for GitHub Pages (ADR-0014), which is
// served under /<repository> and answers unknown paths with 404.html.
export default defineConfig(({ mode }) => ({
	plugins: [
		tailwindcss(),
		sveltekit({
			// SPA: the panel serves build/ and falls back to 200.html for unknown paths.
			adapter: adapter(
				mode === 'demo'
					? { pages: 'build-demo', assets: 'build-demo', fallback: '404.html' }
					: { fallback: '200.html' }
			),
			paths: { base: mode === 'demo' ? ((loadEnv(mode, '.', 'BASE_PATH').BASE_PATH ?? '') as '' | `/${string}`) : '' },
			compilerOptions: { runes: true },
			// Baseline CSP for the static shell. The panel also sends a strict
			// CSP header (frame-ancestors 'none', Trusted Types) from kh-api.
			csp: {
				mode: 'hash',
				directives: {
					'default-src': ['self'],
					'script-src': ['self'],
					// SvelteKit's route announcer sets one inline style; only that
					// exact style is allowed (same hash as kh-api's CSP header,
					// checked by `bun run check:csp`).
					'style-src': ['self', 'unsafe-hashes', 'sha256-S8qMpvofolR8Mpjy4kQvEm7m1q8clzU4dfDH0AmvZjo='],
					'img-src': ['self', 'data:'],
					'connect-src': ['self'],
					'object-src': ['none'],
					'base-uri': ['none'],
					'form-action': ['self']
				}
			}
		})
	]
}));
