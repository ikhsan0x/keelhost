// Static SPA: no server rendering and no prerendered pages. Every path is
// served from the single 200.html shell, so the panel's CSP header (which
// hashes that shell's inline script) matches every page.
export const ssr = false;
export const prerender = false;
