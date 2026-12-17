import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig } from 'vite';

// SvelteKit 3 takes its configuration here; svelte.config.js is no longer read.
export default defineConfig({
	plugins: [
		sveltekit({
			// SPA: the panel serves build/ and falls back to 200.html for unknown paths.
			adapter: adapter({ fallback: '200.html' }),
			compilerOptions: { runes: true },
			// Baseline CSP for the static shell. The panel also sends a strict
			// CSP header (frame-ancestors 'none', Trusted Types) from kh-api.
			csp: {
				mode: 'hash',
				directives: {
					'default-src': ['self'],
					'script-src': ['self'],
					'style-src': ['self'],
					'img-src': ['self', 'data:'],
					'connect-src': ['self'],
					'object-src': ['none'],
					'base-uri': ['none'],
					'form-action': ['self']
				}
			}
		})
	]
});
