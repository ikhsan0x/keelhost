# Landing page

The Keelhost website: one static page in English (`/`) and Indonesian (`/id/`),
with a light and a dark theme, a back-to-top button and an animation in every
section. It needs no framework and no `npm install`.

## Build

```sh
node landing/build.mjs
SITE_URL=https://example.com node landing/build.mjs   # where the site will live
```

The site is written to `landing/dist/` (ignored by Git). Serve that folder
from any static host: GitHub Pages, Cloudflare Pages, Caddy or nginx. `SITE_URL`
sets the canonical links, the `hreflang` alternates, the Open Graph image
and the sitemap; it defaults to `https://ikhsan0x.github.io/keelhost`.

To look at it locally:

```sh
node landing/build.mjs && python3 -m http.server -d landing/dist 8080
```

## Files

| File | What it holds |
|---|---|
| `content.mjs` | Every word on the page, in English and Indonesian, and the colours of both themes |
| `build.mjs` | The HTML template; writes both languages, `robots.txt`, `sitemap.xml` and `site.webmanifest` |
| `icons.mjs` | The line icons |
| `assets/style.css` | The styles, inlined into each page so the first paint needs no extra request |
| `assets/app.js` | Theme toggle, language memory, menu, back-to-top, code tabs, counters, reveal on scroll |
| `assets/hero.js` | The canvas animation in the first section |
| `assets/motion.js` | [Motion](https://motion.dev) 15 (`animate`, `inView`, `stagger`), MIT, 4 KB gzipped |
| `static/` | `og.png` (1200 × 630 social image), `apple-touch-icon.png` and other files copied as they are |

The logo comes from `brand/`; see [brand/README.md](../brand/README.md).

## Speed and SEO

- No web fonts: the system font stack.
- The CSS is inlined; the scripts are modules, so they never block the first
  paint. Motion and the hero animation load after the page, when the browser
  is idle, and the hero animation pauses when it is off screen or the tab is
  hidden.
- Each language has its own URL, `lang`, canonical link, `hreflang`
  alternates, Open Graph and Twitter tags, and JSON-LD
  (`SoftwareApplication` and `FAQPage`).
- `prefers-reduced-motion` turns every animation off, and the hero shows a
  still frame.
